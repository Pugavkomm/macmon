#![allow(dead_code)]

use crate::config::{AppConfig, DisplayStyle};
use macmon::sources::{IOHIDSensors, SMC};
use macmon::{Metrics, Sampler};
use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub struct CoreInfo {
    pub label: String,
    pub die_id: u32,
    pub core_id: u32,
    pub tier: String,
    pub freq_mhz: u32,
    pub load_pct: f32,
    pub scaled_pct: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TierInfo {
    pub label: String,
    pub freq_mhz: u32,
    pub load_pct: f32,
    pub cores: Vec<CoreInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SensorCategory {
    CpuPCluster,
    CpuECluster,
    CpuOther,
    Gpu,
    Soc,
    Battery,
    Storage,
    Other,
}

impl SensorCategory {
    pub fn display_name(self) -> &'static str {
        match self {
            SensorCategory::CpuPCluster => "CPU P-Cluster",
            SensorCategory::CpuECluster => "CPU E-Cluster",
            SensorCategory::CpuOther => "CPU Die",
            SensorCategory::Gpu => "GPU",
            SensorCategory::Soc => "SoC / Die",
            SensorCategory::Battery => "Battery",
            SensorCategory::Storage => "NAND / SSD",
            SensorCategory::Other => "Enclosure",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThermalSensor {
    pub name: String,
    pub raw_key: String,
    pub category: SensorCategory,
    pub temp_c: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThermalSummary {
    pub sensors: Vec<ThermalSensor>,
    pub cpu_temp_avg: Option<f32>,
    pub cpu_temp_max: Option<f32>,
    pub gpu_temp_avg: Option<f32>,
    pub p_cluster_temp: Option<f32>,
    pub e_cluster_temp: Option<f32>,
    pub soc_temp: Option<f32>,
    pub battery_temp: Option<f32>,
    pub nand_temp: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FanInfo {
    pub name: String,
    pub rpm: u32,
    pub max_rpm: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VmDetails {
    pub wired_bytes: u64,
    pub active_bytes: u64,
    pub compressed_bytes: u64,
    pub free_bytes: u64,
    pub inactive_bytes: u64,
    pub purgeable_bytes: u64,
}

impl VmDetails {
    pub fn wired_gb(&self) -> f64 {
        self.wired_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn active_gb(&self) -> f64 {
        self.active_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn compressed_gb(&self) -> f64 {
        self.compressed_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn free_gb(&self) -> f64 {
        self.free_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn inactive_gb(&self) -> f64 {
        self.inactive_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn purgeable_gb(&self) -> f64 {
        self.purgeable_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PowerRails {
    pub cpu_w: f32,
    pub gpu_w: f32,
    pub ane_w: f32,
    pub soc_w: f32,
    pub sys_w: f32,
    pub ram_w: f32,
    pub dc_in_w: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BatteryInfo {
    pub percent: Option<u8>,
    pub is_charging: Option<bool>,
    pub is_plugged: Option<bool>,
    pub dc_in_w: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct SystemMetrics {
    // Model / SoC info
    pub mac_model: Option<String>,
    pub chip_name: Option<String>,
    pub uptime_secs: Option<u64>,

    // Temperatures
    pub cpu_temp: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub thermal_sensors: Vec<ThermalSensor>,
    pub cpu_temp_max: Option<f32>,
    pub p_cluster_temp: Option<f32>,
    pub e_cluster_temp: Option<f32>,
    pub soc_temp: Option<f32>,
    pub battery_temp: Option<f32>,
    pub nand_temp: Option<f32>,

    // CPU load & tiers
    pub cpu_load_pct: f32,
    pub tiers: Vec<TierInfo>,

    // GPU utilization & frequency
    pub gpu_load_pct: f32,
    pub gpu_freq_mhz: u32,
    pub gpu_scaled_pct: f32,

    // Power rails (Watts)
    pub cpu_power_w: f32,
    pub gpu_power_w: f32,
    pub ane_power_w: f32,
    pub soc_power_w: f32,
    pub sys_power_w: f32,
    pub ram_power_w: f32,
    pub dc_in_power_w: Option<f32>,

    // Fans (empty if fanless)
    pub fans: Vec<FanInfo>,

    // Battery
    pub battery_percent: Option<u8>,
    pub battery_charging: Option<bool>,
    pub battery_plugged: Option<bool>,
    pub battery_details: Option<crate::battery::BatteryDetails>,
    pub sleep_stats: Option<crate::vampire::PmsetSleepStats>,

    // Detailed Memory
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_total_bytes: u64,
    pub memory_pressure_pct: Option<u8>,
    pub vm_details: Option<VmDetails>,

    // Disk rates (bytes/sec)
    pub disk_read_bytes_per_sec: Option<u64>,
    pub disk_write_bytes_per_sec: Option<u64>,

    // Network rates (bytes/sec)
    pub net_in_bytes_per_sec: Option<u64>,
    pub net_out_bytes_per_sec: Option<u64>,

    // GPU Memory
    pub gpu_mem_alloc_bytes: Option<u64>,
    pub gpu_mem_in_use_bytes: Option<u64>,
}

impl Default for SystemMetrics {
    fn default() -> Self {
        Self {
            mac_model: None,
            chip_name: None,
            uptime_secs: None,
            cpu_temp: None,
            gpu_temp: None,
            thermal_sensors: Vec::new(),
            cpu_temp_max: None,
            p_cluster_temp: None,
            e_cluster_temp: None,
            soc_temp: None,
            battery_temp: None,
            nand_temp: None,
            cpu_load_pct: 0.0,
            tiers: Vec::new(),
            gpu_load_pct: 0.0,
            gpu_freq_mhz: 0,
            gpu_scaled_pct: 0.0,
            cpu_power_w: 0.0,
            gpu_power_w: 0.0,
            ane_power_w: 0.0,
            soc_power_w: 0.0,
            sys_power_w: 0.0,
            ram_power_w: 0.0,
            dc_in_power_w: None,
            fans: Vec::new(),
            battery_percent: None,
            battery_charging: None,
            battery_plugged: None,
            battery_details: None,
            sleep_stats: None,
            ram_used_bytes: 0,
            ram_total_bytes: 0,
            swap_used_bytes: 0,
            swap_total_bytes: 0,
            memory_pressure_pct: None,
            vm_details: None,
            disk_read_bytes_per_sec: None,
            disk_write_bytes_per_sec: None,
            net_in_bytes_per_sec: None,
            net_out_bytes_per_sec: None,
            gpu_mem_alloc_bytes: None,
            gpu_mem_in_use_bytes: None,
        }
    }
}

/// Validates whether a thermal sensor reading in Celsius is physically plausible.
pub fn is_valid_sensor_temp(temp_c: f32) -> bool {
    temp_c.is_finite() && temp_c > 5.0 && temp_c < 125.0
}

/// Classifies an Apple Silicon 4-character SMC temperature key into a semantic sensor category.
pub fn classify_smc_key(key: &str) -> Option<SensorCategory> {
    if key.len() != 4 || !key.starts_with('T') {
        return None;
    }

    if key.starts_with("Tp") {
        Some(SensorCategory::CpuPCluster)
    } else if key.starts_with("Te") {
        Some(SensorCategory::CpuECluster)
    } else if key.starts_with("Tc") || key.starts_with("TC0") || key.starts_with("TCM") {
        Some(SensorCategory::CpuOther)
    } else if key.starts_with("Tg") {
        Some(SensorCategory::Gpu)
    } else if key.starts_with("TB") {
        Some(SensorCategory::Battery)
    } else if key.starts_with("TH") || key.starts_with("TN") {
        Some(SensorCategory::Storage)
    } else if key.starts_with("Ts") {
        // Ts*P keys on Apple Silicon track palm-rest / enclosure skin proximity rather than SoC die
        if key.ends_with('P') || key.ends_with('p') {
            Some(SensorCategory::Other)
        } else {
            Some(SensorCategory::Soc)
        }
    } else if key.starts_with("TS") {
        Some(SensorCategory::Soc)
    } else if key.starts_with("Tm") || key.starts_with("Tw") {
        Some(SensorCategory::Other)
    } else {
        None
    }
}

/// Classifies an Apple Silicon IOHID temperature sensor name into a semantic sensor category.
pub fn classify_iohid_sensor(name: &str) -> Option<SensorCategory> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("pacc") {
        Some(SensorCategory::CpuPCluster)
    } else if lower.starts_with("eacc") {
        Some(SensorCategory::CpuECluster)
    } else if lower.starts_with("gpu") || lower.contains("gpu mtr") {
        Some(SensorCategory::Gpu)
    } else if lower.starts_with("soc")
        || lower.contains("soc mtr")
        || lower.contains("pmu tdie")
        || lower.contains("tdie")
        || lower.contains("ane mtr")
    {
        Some(SensorCategory::Soc)
    } else if lower.contains("battery") || lower.contains("batt") {
        Some(SensorCategory::Battery)
    } else if lower.starts_with("nand") || lower.contains("nand") || lower.contains("ssd") {
        Some(SensorCategory::Storage)
    } else if lower.contains("cpu") {
        Some(SensorCategory::CpuOther)
    } else if lower.contains("tdev")
        || lower.contains("enclosure")
        || lower.contains("palm")
        || lower.contains("airport")
    {
        Some(SensorCategory::Other)
    } else {
        None
    }
}

/// Filters, deduplicates, and summarizes raw `(raw_key, category, temp_c)` readings into clean grouped sensors.
pub fn summarize_thermal_readings(readings: &[(String, SensorCategory, f32)]) -> ThermalSummary {
    let mut seen_keys = HashSet::new();

    #[derive(Default)]
    struct Bucket {
        sum: f32,
        count: u32,
        max_temp: f32,
        hottest_key: String,
    }

    impl Bucket {
        fn add(&mut self, key: &str, temp: f32) {
            self.sum += temp;
            self.count += 1;
            if self.count == 1 || temp > self.max_temp {
                self.max_temp = temp;
                self.hottest_key = key.to_string();
            }
        }

        fn avg(&self) -> Option<f32> {
            (self.count > 0).then(|| self.sum / self.count as f32)
        }
    }

    let mut p_cluster = Bucket::default();
    let mut e_cluster = Bucket::default();
    let mut cpu_other = Bucket::default();
    let mut gpu = Bucket::default();
    let mut soc = Bucket::default();
    let mut battery = Bucket::default();
    let mut storage = Bucket::default();
    let mut other = Bucket::default();

    let mut cpu_sum = 0.0f32;
    let mut cpu_count = 0u32;
    let mut cpu_max: Option<f32> = None;

    for (raw_key, cat, temp_c) in readings {
        if !is_valid_sensor_temp(*temp_c) {
            continue;
        }
        if !seen_keys.insert(raw_key.as_str()) {
            continue;
        }

        match cat {
            SensorCategory::CpuPCluster => {
                p_cluster.add(raw_key, *temp_c);
                cpu_sum += *temp_c;
                cpu_count += 1;
                cpu_max = Some(cpu_max.map_or(*temp_c, |m| m.max(*temp_c)));
            }
            SensorCategory::CpuECluster => {
                e_cluster.add(raw_key, *temp_c);
                cpu_sum += *temp_c;
                cpu_count += 1;
                cpu_max = Some(cpu_max.map_or(*temp_c, |m| m.max(*temp_c)));
            }
            SensorCategory::CpuOther => {
                cpu_other.add(raw_key, *temp_c);
                cpu_sum += *temp_c;
                cpu_count += 1;
                cpu_max = Some(cpu_max.map_or(*temp_c, |m| m.max(*temp_c)));
            }
            SensorCategory::Gpu => gpu.add(raw_key, *temp_c),
            SensorCategory::Soc => soc.add(raw_key, *temp_c),
            SensorCategory::Battery => battery.add(raw_key, *temp_c),
            SensorCategory::Storage => storage.add(raw_key, *temp_c),
            SensorCategory::Other => other.add(raw_key, *temp_c),
        }
    }

    let mut sensors = Vec::new();
    let ordered = [
        (SensorCategory::CpuPCluster, &p_cluster),
        (SensorCategory::CpuECluster, &e_cluster),
        (SensorCategory::CpuOther, &cpu_other),
        (SensorCategory::Gpu, &gpu),
        (SensorCategory::Soc, &soc),
        (SensorCategory::Battery, &battery),
        (SensorCategory::Storage, &storage),
    ];

    for (cat, bucket) in ordered {
        if let Some(avg) = bucket.avg() {
            sensors.push(ThermalSensor {
                name: cat.display_name().to_string(),
                raw_key: bucket.hottest_key.clone(),
                category: cat,
                temp_c: avg,
            });
        }
    }

    // Include Enclosure / Other only if we have readings for it
    if let Some(avg) = other.avg() {
        sensors.push(ThermalSensor {
            name: SensorCategory::Other.display_name().to_string(),
            raw_key: other.hottest_key.clone(),
            category: SensorCategory::Other,
            temp_c: avg,
        });
    }

    let cpu_temp_avg = (cpu_count > 0).then(|| cpu_sum / cpu_count as f32);

    ThermalSummary {
        sensors,
        cpu_temp_avg,
        cpu_temp_max: cpu_max,
        gpu_temp_avg: gpu.avg(),
        p_cluster_temp: p_cluster.avg(),
        e_cluster_temp: e_cluster.avg(),
        soc_temp: soc.avg(),
        battery_temp: battery.avg(),
        nand_temp: storage.avg(),
    }
}

/// Lightweight persistent thermal sensor reader opened once at startup.
struct ThermalReader {
    smc: Option<SMC>,
    smc_keys: Vec<(String, SensorCategory)>,
    hid: Option<IOHIDSensors>,
    use_hid_fallback: bool,
}

impl ThermalReader {
    fn new() -> Self {
        let mut smc_keys = Vec::new();
        let smc = match SMC::new() {
            Ok(mut conn) => {
                if let Ok(all_keys) = conn.read_all_keys() {
                    let mut seen = HashSet::new();
                    for key in all_keys {
                        if let Some(cat) = classify_smc_key(&key) {
                            if seen.insert(key.clone()) && conn.read_float_val(&key).is_ok() {
                                smc_keys.push((key, cat));
                            }
                        }
                    }
                    smc_keys.sort_by(|a, b| a.0.cmp(&b.0));
                }
                if smc_keys.is_empty() {
                    None
                } else {
                    Some(conn)
                }
            }
            Err(_) => None,
        };

        // Prefer zero-leak SMC reads whenever SMC thermal keys are present;
        // only open IOHID fallback if SMC is unavailable (e.g. older macOS < 14).
        let use_hid_fallback = smc_keys.is_empty();
        let hid = if use_hid_fallback {
            IOHIDSensors::new().ok()
        } else {
            None
        };

        Self {
            smc,
            smc_keys,
            hid,
            use_hid_fallback,
        }
    }

    fn read(&mut self) -> ThermalSummary {
        let mut raw = Vec::new();

        if let Some(ref mut smc) = self.smc {
            for (key, cat) in &self.smc_keys {
                if let Ok(val) = smc.read_float_val(key) {
                    if is_valid_sensor_temp(val) {
                        raw.push((key.clone(), *cat, val));
                    }
                }
            }
        }

        if self.use_hid_fallback {
            if let Some(ref hid) = self.hid {
                for (name, val) in hid.get_metrics() {
                    if let Some(cat) = classify_iohid_sensor(&name) {
                        if is_valid_sensor_temp(val) {
                            raw.push((name, cat, val));
                        }
                    }
                }
            }
        }

        summarize_thermal_readings(&raw)
    }
}

impl SystemMetrics {
    pub fn from_macmon(m: &Metrics) -> Self {
        let (mac_model, chip_name) = get_hardware_info();
        Self::from_macmon_with_hardware(m, mac_model, chip_name)
    }

    pub fn from_macmon_with_hardware(
        m: &Metrics,
        mac_model: Option<String>,
        chip_name: Option<String>,
    ) -> Self {
        let tiers: Vec<TierInfo> = m
            .cpu_tiers
            .iter()
            .map(|t| {
                let mut sorted_cores = t.cores.clone();
                sorted_cores.sort_by_key(|c| (c.die_id, c.core_id));
                let cores: Vec<CoreInfo> = sorted_cores
                    .into_iter()
                    .enumerate()
                    .map(|(idx, c)| CoreInfo {
                        label: format!("{}{}", t.label, idx),
                        die_id: c.die_id as u32,
                        core_id: c.core_id as u32,
                        tier: t.label.clone(),
                        freq_mhz: c.freq_mhz,
                        load_pct: (c.active_ratio * 100.0).clamp(0.0, 100.0),
                        scaled_pct: (c.scaled_ratio * 100.0).clamp(0.0, 100.0),
                    })
                    .collect();

                TierInfo {
                    label: t.label.clone(),
                    freq_mhz: t.freq_mhz,
                    load_pct: (t.active_ratio * 100.0).clamp(0.0, 100.0),
                    cores,
                }
            })
            .collect();

        let fans: Vec<FanInfo> = m
            .fans
            .iter()
            .map(|f| FanInfo {
                name: f.name.clone(),
                rpm: f.rpm,
                max_rpm: f.max_rpm,
            })
            .collect();

        let vm_details = get_vm_details();
        let cpu_temp = m.temp.cpu_temp_avg.filter(|&t| is_valid_sensor_temp(t));
        let gpu_temp = m.temp.gpu_temp_avg.filter(|&t| is_valid_sensor_temp(t));

        Self {
            mac_model,
            chip_name,
            uptime_secs: m.uptime.or_else(get_uptime_secs),
            cpu_temp,
            gpu_temp,
            thermal_sensors: Vec::new(),
            cpu_temp_max: cpu_temp,
            p_cluster_temp: None,
            e_cluster_temp: None,
            soc_temp: None,
            battery_temp: None,
            nand_temp: None,
            cpu_load_pct: (m.cpu_active_ratio * 100.0).clamp(0.0, 100.0),
            tiers,
            gpu_load_pct: (m.gpu_active_ratio * 100.0).clamp(0.0, 100.0),
            gpu_freq_mhz: m.gpu_freq_mhz,
            gpu_scaled_pct: (m.gpu_scaled_ratio * 100.0).clamp(0.0, 100.0),
            cpu_power_w: m.cpu_power as f32,
            gpu_power_w: m.gpu_power as f32,
            ane_power_w: m.ane_power as f32,
            soc_power_w: m.chip_power as f32,
            sys_power_w: m.sys_power as f32,
            ram_power_w: m.ram_power as f32,
            dc_in_power_w: m.dc_in_power,
            fans,
            battery_percent: m.battery_percent,
            battery_charging: m.battery_charging,
            battery_plugged: m.battery_plugged,
            battery_details: None,
            sleep_stats: None,
            ram_used_bytes: m.memory.ram_usage,
            ram_total_bytes: m.memory.ram_total,
            swap_used_bytes: m.memory.swap_usage,
            swap_total_bytes: m.memory.swap_total,
            memory_pressure_pct: m.memory.pressure_percent,
            vm_details,
            disk_read_bytes_per_sec: m.disk_read,
            disk_write_bytes_per_sec: m.disk_write,
            net_in_bytes_per_sec: m.net_in,
            net_out_bytes_per_sec: m.net_out,
            gpu_mem_alloc_bytes: m.gpu_mem_alloc,
            gpu_mem_in_use_bytes: m.gpu_mem_in_use,
        }
    }

    /// Merges detailed thermal readings from `ThermalSummary` into this metrics snapshot.
    pub fn apply_thermal_summary(&mut self, summary: ThermalSummary) {
        if self.cpu_temp.is_none() {
            self.cpu_temp = summary.cpu_temp_avg;
        }
        if self.gpu_temp.is_none() {
            self.gpu_temp = summary.gpu_temp_avg;
        }
        self.cpu_temp_max = match (summary.cpu_temp_max, self.cpu_temp) {
            (Some(mx), Some(avg)) => Some(mx.max(avg)),
            (a, b) => a.or(b),
        };
        self.p_cluster_temp = summary.p_cluster_temp;
        self.e_cluster_temp = summary.e_cluster_temp;
        self.soc_temp = summary.soc_temp;
        self.battery_temp = summary.battery_temp;
        self.nand_temp = summary.nand_temp;
        self.thermal_sensors = summary.sensors;
    }

    /// Returns all individual CPU cores across all tiers in order (e.g., E0..E5, P0..P3).
    pub fn all_cores(&self) -> Vec<&CoreInfo> {
        self.tiers.iter().flat_map(|t| t.cores.iter()).collect()
    }

    /// Returns Efficiency-core tier load percentage (or 0.0 if absent).
    pub fn e_core_load_pct(&self) -> f32 {
        self.tiers
            .iter()
            .find(|t| t.label == "E")
            .map(|t| t.load_pct)
            .unwrap_or(0.0)
    }

    /// Returns Performance/Super-core tier load percentage (or 0.0 if absent).
    pub fn p_core_load_pct(&self) -> f32 {
        self.tiers
            .iter()
            .find(|t| t.label == "P")
            .or_else(|| self.tiers.iter().find(|t| t.label == "S"))
            .map(|t| t.load_pct)
            .unwrap_or(0.0)
    }

    pub fn ram_used_gb(&self) -> f64 {
        self.ram_used_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn ram_total_gb(&self) -> f64 {
        self.ram_total_bytes as f64 / 1024.0 / 1024.0 / 1024.0
    }

    pub fn ram_pct(&self) -> f64 {
        if self.ram_total_bytes > 0 {
            (self.ram_used_bytes as f64 / self.ram_total_bytes as f64) * 100.0
        } else {
            0.0
        }
    }

    pub fn swap_used_mb(&self) -> f64 {
        self.swap_used_bytes as f64 / 1024.0 / 1024.0
    }

    pub fn swap_total_mb(&self) -> f64 {
        self.swap_total_bytes as f64 / 1024.0 / 1024.0
    }

    pub fn swap_pct(&self) -> f64 {
        if self.swap_total_bytes > 0 {
            (self.swap_used_bytes as f64 / self.swap_total_bytes as f64) * 100.0
        } else {
            0.0
        }
    }

    pub fn wired_gb(&self) -> Option<f64> {
        self.vm_details.map(|v| v.wired_gb())
    }

    pub fn active_gb(&self) -> Option<f64> {
        self.vm_details.map(|v| v.active_gb())
    }

    pub fn compressed_gb(&self) -> Option<f64> {
        self.vm_details.map(|v| v.compressed_gb())
    }

    pub fn free_gb(&self) -> Option<f64> {
        self.vm_details.map(|v| v.free_gb())
    }

    pub fn inactive_gb(&self) -> Option<f64> {
        self.vm_details.map(|v| v.inactive_gb())
    }

    pub fn purgeable_gb(&self) -> Option<f64> {
        self.vm_details.map(|v| v.purgeable_gb())
    }

    pub fn has_fans(&self) -> bool {
        !self.fans.is_empty()
    }

    pub fn has_battery(&self) -> bool {
        self.battery_percent.is_some() || self.battery_plugged.is_some()
    }

    pub fn is_charging(&self) -> bool {
        self.battery_charging == Some(true)
    }

    pub fn is_plugged(&self) -> bool {
        self.battery_plugged == Some(true)
    }

    pub fn battery_info(&self) -> BatteryInfo {
        BatteryInfo {
            percent: self.battery_percent,
            is_charging: self.battery_charging,
            is_plugged: self.battery_plugged,
            dc_in_w: self.dc_in_power_w,
        }
    }

    pub fn power_rails(&self) -> PowerRails {
        PowerRails {
            cpu_w: self.cpu_power_w,
            gpu_w: self.gpu_power_w,
            ane_w: self.ane_power_w,
            soc_w: self.soc_power_w,
            sys_w: self.sys_power_w,
            ram_w: self.ram_power_w,
            dc_in_w: self.dc_in_power_w,
        }
    }

    pub fn net_in_rate(&self) -> u64 {
        self.net_in_bytes_per_sec.unwrap_or(0)
    }

    pub fn net_out_rate(&self) -> u64 {
        self.net_out_bytes_per_sec.unwrap_or(0)
    }

    pub fn disk_read_rate(&self) -> u64 {
        self.disk_read_bytes_per_sec.unwrap_or(0)
    }

    pub fn disk_write_rate(&self) -> u64 {
        self.disk_write_bytes_per_sec.unwrap_or(0)
    }

    pub fn format_uptime(secs: u64) -> String {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        let mins = (secs % 3_600) / 60;
        if days > 0 {
            format!("{}d {}h {}m", days, hours, mins)
        } else if hours > 0 {
            format!("{}h {}m", hours, mins)
        } else {
            format!("{}m", mins)
        }
    }

    pub fn format_rate(bytes_per_sec: u64) -> String {
        const KB: f64 = 1024.0;
        const MB: f64 = 1024.0 * 1024.0;
        const GB: f64 = 1024.0 * 1024.0 * 1024.0;

        let b = bytes_per_sec as f64;
        if b >= GB {
            format!("{:.1} GB/s", b / GB)
        } else if b >= MB {
            format!("{:.1} MB/s", b / MB)
        } else if b >= KB {
            format!("{:.0} KB/s", b / KB)
        } else {
            format!("{} B/s", bytes_per_sec)
        }
    }

    pub fn format_bytes(bytes: u64) -> String {
        const KB: f64 = 1024.0;
        const MB: f64 = 1024.0 * 1024.0;
        const GB: f64 = 1024.0 * 1024.0 * 1024.0;

        let b = bytes as f64;
        if b >= GB {
            format!("{:.2} GB", b / GB)
        } else if b >= MB {
            format!("{:.1} MB", b / MB)
        } else if b >= KB {
            format!("{:.0} KB", b / KB)
        } else {
            format!("{} B", bytes)
        }
    }

    /// Backward-compatible v0.1.0 status bar title formatter.
    pub fn format_title(&self, style: DisplayStyle) -> String {
        let cfg = AppConfig {
            style,
            ..Default::default()
        };
        self.format_title_with_config(&cfg)
    }

    /// Formats the menu bar status title honoring `style`, `temp_unit`, and `menubar` visibility toggles.
    pub fn format_title_with_config(&self, config: &AppConfig) -> String {
        let mb = config.menubar;
        let unit = config.temp_unit;

        let temp_str = match self.cpu_temp {
            Some(c) => format!("{:.0}{}", unit.convert(c), unit.symbol()),
            None => format!("--{}", unit.symbol()),
        };
        let temp_short = match self.cpu_temp {
            Some(c) => format!("{:.0}°", unit.convert(c)),
            None => "--°".to_string(),
        };

        let load_str = format!("{:.0}%", self.cpu_load_pct.round());
        let ram_str = format!("{:.1}G", self.ram_used_gb());
        let ram_short = format!("{:.0}G", self.ram_used_gb());

        let has_significant_swap = mb.show_swap && self.swap_used_bytes > (50 * 1024 * 1024);
        let swap_extra = if has_significant_swap {
            format!(" ({:.0}MS)", self.swap_used_mb())
        } else {
            String::new()
        };

        let power_str = format!("{:.1}W", self.soc_power_w);
        let power_short = format!("{:.0}W", self.soc_power_w);

        let text = match config.style {
            DisplayStyle::Compact => {
                let mut parts = Vec::new();
                if mb.show_temp {
                    parts.push(temp_str);
                }
                if mb.show_cpu_load {
                    parts.push(load_str);
                }
                if mb.show_ram {
                    parts.push(format!("{}{}", ram_str, swap_extra));
                } else if has_significant_swap {
                    parts.push(format!("{:.0}MS", self.swap_used_mb()));
                }
                if mb.show_power {
                    parts.push(power_str);
                }
                parts.join("  ")
            }
            DisplayStyle::WithIcons => {
                let mut parts = Vec::new();
                if mb.show_temp {
                    parts.push(format!("🌡 {}", temp_str));
                }
                if mb.show_cpu_load {
                    parts.push(format!("⚡ {}", load_str));
                }
                if mb.show_ram {
                    parts.push(format!("🧠 {}{}", ram_str, swap_extra));
                } else if has_significant_swap {
                    parts.push(format!("💾 {:.0}MS", self.swap_used_mb()));
                }
                if mb.show_power {
                    parts.push(format!("🔌 {}", power_str));
                }
                parts.join("  ")
            }
            DisplayStyle::Minimal => {
                let mut parts = Vec::new();
                if mb.show_temp {
                    parts.push(temp_short);
                }
                if mb.show_cpu_load {
                    parts.push(load_str);
                }
                if mb.show_ram {
                    parts.push(format!("{}{}", ram_short, swap_extra));
                } else if has_significant_swap {
                    parts.push(format!("{:.0}MS", self.swap_used_mb()));
                }
                if mb.show_power {
                    parts.push(power_short);
                }
                parts.join(" ")
            }
            DisplayStyle::Detailed => {
                let mut groups = Vec::new();
                let mut cpu_parts = Vec::new();
                if mb.show_temp {
                    cpu_parts.push(temp_str);
                }
                if mb.show_cpu_load {
                    cpu_parts.push(load_str);
                }
                if !cpu_parts.is_empty() {
                    groups.push(format!("CPU: {}", cpu_parts.join(" ")));
                }
                if mb.show_ram {
                    groups.push(format!("RAM: {}{}", ram_str, swap_extra));
                } else if has_significant_swap {
                    groups.push(format!("Swap: {:.0}M", self.swap_used_mb()));
                }
                if mb.show_power {
                    groups.push(format!("PWR: {}", power_str));
                }
                groups.join(" | ")
            }
        };

        if text.is_empty() {
            if mb.show_mini_graph {
                String::new()
            } else {
                "MacMon".to_string()
            }
        } else {
            text
        }
    }
}

pub fn get_vm_details() -> Option<VmDetails> {
    let s = crate::purge::get_vm_stats()?;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 };
    let page_size = if page_size == 0 { 16384 } else { page_size };

    Some(VmDetails {
        wired_bytes: s.wire_count as u64 * page_size,
        active_bytes: s.active_count as u64 * page_size,
        compressed_bytes: s.compressor_page_count as u64 * page_size,
        free_bytes: (s.free_count as u64 + s.speculative_count as u64) * page_size,
        inactive_bytes: s.inactive_count as u64 * page_size,
        purgeable_bytes: s.purgeable_count as u64 * page_size,
    })
}

pub fn get_uptime_secs() -> Option<u64> {
    let mut boot: libc::timeval = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::timeval>();
    let mut mib = [libc::CTL_KERN, libc::KERN_BOOTTIME];
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            &mut boot as *mut libc::timeval as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 || boot.tv_sec <= 0 {
        return None;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    now.checked_sub(boot.tv_sec as u64)
}

fn get_sysctl_string(name: &str) -> Option<String> {
    use std::ffi::CString;
    let c_name = CString::new(name).ok()?;
    let mut size: usize = 0;
    unsafe {
        if libc::sysctlbyname(
            c_name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
            || size == 0
        {
            return None;
        }
        let mut buf = vec![0u8; size];
        if libc::sysctlbyname(
            c_name.as_ptr(),
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        while buf.last() == Some(&0) {
            buf.pop();
        }
        String::from_utf8(buf).ok()
    }
}

pub fn get_hardware_info() -> (Option<String>, Option<String>) {
    let mut model = None;
    let mut chip = None;

    if let Ok(soc) = macmon::SocInfo::new() {
        if !soc.mac_model.is_empty() {
            model = Some(soc.mac_model);
        }
        if !soc.chip_name.is_empty() {
            chip = Some(soc.chip_name);
        }
    }

    if model.is_none() {
        model = get_sysctl_string("hw.model");
    }
    if chip.is_none() {
        chip = get_sysctl_string("machdep.cpu.brand_string");
    }

    (model, chip)
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
struct HostCpuLoadInfo {
    cpu_ticks: [u32; 4], // CPU_STATE_USER=0, CPU_STATE_SYSTEM=1, CPU_STATE_IDLE=2, CPU_STATE_NICE=3
}

unsafe extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics(
        host: u32,
        flavor: i32,
        out: *mut libc::c_void,
        count: *mut u32,
    ) -> i32;
}

fn get_host_cpu_ticks() -> Option<[u32; 4]> {
    let mut info: HostCpuLoadInfo = unsafe { std::mem::zeroed() };
    let mut count =
        (std::mem::size_of::<HostCpuLoadInfo>() / std::mem::size_of::<i32>()) as u32;
    let ret = unsafe {
        host_statistics(
            mach_host_self(),
            3, // HOST_CPU_LOAD_INFO
            &mut info as *mut _ as *mut libc::c_void,
            &mut count,
        )
    };
    if ret == 0 {
        Some(info.cpu_ticks)
    } else {
        None
    }
}

pub struct Collector {
    sampler: Option<Sampler>,
    thermal_reader: ThermalReader,
    battery_reader: crate::battery::BatteryReader,
    mac_model: Option<String>,
    chip_name: Option<String>,
    prev_cpu_ticks: Option<[u32; 4]>,
    created_at: Instant,
    last_sample_at: Option<Instant>,
}

impl Collector {
    pub fn new() -> Self {
        let sampler = match Sampler::new() {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("[macmon] Warning: failed to initialize macmon Sampler: {e}");
                None
            }
        };
        let thermal_reader = ThermalReader::new();
        let battery_reader = crate::battery::BatteryReader::new();
        let (mac_model, chip_name) = get_hardware_info();
        let prev_cpu_ticks = get_host_cpu_ticks();
        Self {
            sampler,
            thermal_reader,
            battery_reader,
            mac_model,
            chip_name,
            prev_cpu_ticks,
            created_at: Instant::now(),
            last_sample_at: None,
        }
    }

    /// Blocks over `sample_duration_ms` to collect a complete metrics snapshot (ideal for `--once` or initial sample).
    pub fn sample(&mut self, sample_duration_ms: u32) -> SystemMetrics {
        let mut metrics = if let Some(ref mut s) = self.sampler {
            match s.get_metrics(sample_duration_ms) {
                Ok(m) => SystemMetrics::from_macmon_with_hardware(
                    &m,
                    self.mac_model.clone(),
                    self.chip_name.clone(),
                ),
                Err(e) => {
                    eprintln!("[macmon] Warning: sample error: {e}");
                    self.fallback_sample(sample_duration_ms)
                }
            }
        } else {
            self.fallback_sample(sample_duration_ms)
        };

        let summary = self.thermal_reader.read();
        metrics.apply_thermal_summary(summary);
        self.apply_battery_details(&mut metrics);
        self.last_sample_at = Some(Instant::now());
        metrics
    }

    /// Samples immediately over the interval since the previous sample (single-wakeup polling loop).
    /// On the very first call right after `Collector::new()`, applies a short warmup if < 50ms has elapsed
    /// so initial counter deltas are valid.
    pub fn sample_now(&mut self) -> SystemMetrics {
        const MIN_INITIAL_WARMUP: Duration = Duration::from_millis(50);

        if self.last_sample_at.is_none() {
            let elapsed = self.created_at.elapsed();
            if elapsed < MIN_INITIAL_WARMUP {
                std::thread::sleep(MIN_INITIAL_WARMUP - elapsed);
            }
        }

        let mut metrics = if let Some(ref mut s) = self.sampler {
            match s.get_metrics_now() {
                Ok(m) => SystemMetrics::from_macmon_with_hardware(
                    &m,
                    self.mac_model.clone(),
                    self.chip_name.clone(),
                ),
                Err(e) => {
                    eprintln!("[macmon] Warning: sample_now error: {e}");
                    self.fallback_sample(0)
                }
            }
        } else {
            self.fallback_sample(0)
        };

        let summary = self.thermal_reader.read();
        metrics.apply_thermal_summary(summary);
        self.apply_battery_details(&mut metrics);
        self.last_sample_at = Some(Instant::now());
        metrics
    }

    fn apply_battery_details(&mut self, metrics: &mut SystemMetrics) {
        if let Some((mut bd, basic)) = self.battery_reader.read_with_basic() {
            if metrics.battery_percent.is_none() {
                metrics.battery_percent = basic.percent;
            }
            if metrics.battery_charging.is_none() {
                metrics.battery_charging = basic.is_charging;
            }
            if metrics.battery_plugged.is_none() {
                metrics.battery_plugged = basic.is_plugged;
            }
            if metrics.battery_temp.is_none() {
                metrics.battery_temp = bd.temperature_c;
            }
            if bd.temperature_c.is_none() {
                bd.temperature_c = metrics.battery_temp;
            }
            metrics.battery_details = Some(bd);
        }
    }

    fn fallback_sample(&mut self, sample_duration_ms: u32) -> SystemMetrics {
        if sample_duration_ms > 0 {
            std::thread::sleep(Duration::from_millis(sample_duration_ms as u64));
        }

        let mut m = SystemMetrics::default();
        m.mac_model = self.mac_model.clone();
        m.chip_name = self.chip_name.clone();
        m.uptime_secs = get_uptime_secs();

        // CPU load calculation in fallback via Mach ticks
        if let Some(curr_ticks) = get_host_cpu_ticks() {
            if let Some(prev) = self.prev_cpu_ticks {
                let user_d = curr_ticks[0].wrapping_sub(prev[0]) as u64;
                let sys_d = curr_ticks[1].wrapping_sub(prev[1]) as u64;
                let idle_d = curr_ticks[2].wrapping_sub(prev[2]) as u64;
                let nice_d = curr_ticks[3].wrapping_sub(prev[3]) as u64;

                let active_d = user_d + sys_d + nice_d;
                let total_d = active_d + idle_d;
                if total_d > 0 {
                    m.cpu_load_pct = ((active_d as f64 / total_d as f64) * 100.0) as f32;
                }
            }
            self.prev_cpu_ticks = Some(curr_ticks);
        }

        // Query RAM total via sysctl
        let mut total_mem: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        unsafe {
            let mut name = [libc::CTL_HW, libc::HW_MEMSIZE];
            if libc::sysctl(
                name.as_mut_ptr(),
                2,
                &mut total_mem as *mut u64 as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            ) == 0
            {
                m.ram_total_bytes = total_mem;
            }
        }

        // Query Mach VM Details
        if let Some(vm) = get_vm_details() {
            m.ram_used_bytes = vm.wired_bytes + vm.active_bytes + vm.compressed_bytes;
            m.vm_details = Some(vm);
        }

        // Query Swap via sysctl
        #[repr(C)]
        struct XswUsage {
            xsu_total: u64,
            xsu_avail: u64,
            xsu_used: u64,
            xsu_pagesize: u32,
            xsu_encrypted: bool,
        }
        let mut swap: XswUsage = unsafe { std::mem::zeroed() };
        let mut swap_len = std::mem::size_of::<XswUsage>();
        unsafe {
            let mut name = [libc::CTL_VM, libc::VM_SWAPUSAGE];
            if libc::sysctl(
                name.as_mut_ptr(),
                2,
                &mut swap as *mut XswUsage as *mut libc::c_void,
                &mut swap_len,
                std::ptr::null_mut(),
                0,
            ) == 0
            {
                m.swap_total_bytes = swap.xsu_total;
                m.swap_used_bytes = swap.xsu_used;
            }
        }

        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MenuBarConfig, TempUnit};
    use macmon::{CpuCoreMetrics, CpuTierMetrics, TempMetrics};

    #[test]
    fn test_system_metrics_defaults() {
        let m = SystemMetrics::default();
        assert_eq!(m.ram_used_gb(), 0.0);
        assert_eq!(m.ram_total_gb(), 0.0);
        assert_eq!(m.ram_pct(), 0.0);
        assert_eq!(m.swap_used_mb(), 0.0);
        assert_eq!(m.swap_total_mb(), 0.0);
        assert_eq!(m.swap_pct(), 0.0);
        assert_eq!(m.has_fans(), false);
        assert_eq!(m.has_battery(), false);
        assert_eq!(m.is_charging(), false);
        assert_eq!(m.is_plugged(), false);
        assert_eq!(m.wired_gb(), None);
        assert_eq!(m.active_gb(), None);
        assert_eq!(m.compressed_gb(), None);
        assert_eq!(m.free_gb(), None);
        assert_eq!(m.net_in_rate(), 0);
        assert_eq!(m.net_out_rate(), 0);
        assert_eq!(m.disk_read_rate(), 0);
        assert_eq!(m.disk_write_rate(), 0);
        assert_eq!(m.gpu_load_pct, 0.0);
        assert_eq!(m.gpu_freq_mhz, 0);
        assert_eq!(m.gpu_scaled_pct, 0.0);
        assert_eq!(m.uptime_secs, None);
        assert!(m.thermal_sensors.is_empty());
        assert_eq!(m.battery_details, None);
    }

    #[test]
    fn test_vm_details_helpers() {
        let vm = VmDetails {
            wired_bytes: 4 * 1024 * 1024 * 1024,
            active_bytes: 6 * 1024 * 1024 * 1024,
            compressed_bytes: 2 * 1024 * 1024 * 1024,
            free_bytes: 1024 * 1024 * 1024,
            inactive_bytes: 512 * 1024 * 1024,
            purgeable_bytes: 256 * 1024 * 1024,
        };

        assert!((vm.wired_gb() - 4.0).abs() < 0.001);
        assert!((vm.active_gb() - 6.0).abs() < 0.001);
        assert!((vm.compressed_gb() - 2.0).abs() < 0.001);
        assert!((vm.free_gb() - 1.0).abs() < 0.001);
        assert!((vm.inactive_gb() - 0.5).abs() < 0.001);
        assert!((vm.purgeable_gb() - 0.25).abs() < 0.001);
    }

    #[test]
    fn test_format_rate_and_bytes() {
        assert_eq!(SystemMetrics::format_rate(500), "500 B/s");
        assert_eq!(SystemMetrics::format_rate(1024), "1 KB/s");
        assert_eq!(SystemMetrics::format_rate(1024 * 1024 * 5), "5.0 MB/s");
        assert_eq!(SystemMetrics::format_rate(1024 * 1024 * 1024 * 2), "2.0 GB/s");

        assert_eq!(SystemMetrics::format_bytes(500), "500 B");
        assert_eq!(SystemMetrics::format_bytes(1024 * 512), "512 KB");
        assert_eq!(SystemMetrics::format_bytes(1024 * 1024 * 256), "256.0 MB");
        assert_eq!(SystemMetrics::format_bytes(1024 * 1024 * 1024 * 8), "8.00 GB");

        assert_eq!(SystemMetrics::format_uptime(45 * 60), "45m");
        assert_eq!(SystemMetrics::format_uptime(4 * 3600 + 15 * 60), "4h 15m");
        assert_eq!(
            SystemMetrics::format_uptime(2 * 86400 + 3 * 3600 + 7 * 60),
            "2d 3h 7m"
        );
    }

    #[test]
    fn test_power_rails() {
        let mut m = SystemMetrics::default();
        m.cpu_power_w = 3.5;
        m.gpu_power_w = 1.2;
        m.ane_power_w = 0.5;
        m.soc_power_w = 6.0;
        m.sys_power_w = 8.0;
        m.ram_power_w = 0.8;
        m.dc_in_power_w = Some(20.0);

        let p = m.power_rails();
        assert_eq!(p.cpu_w, 3.5);
        assert_eq!(p.gpu_w, 1.2);
        assert_eq!(p.ane_w, 0.5);
        assert_eq!(p.soc_w, 6.0);
        assert_eq!(p.sys_w, 8.0);
        assert_eq!(p.ram_w, 0.8);
        assert_eq!(p.dc_in_w, Some(20.0));
    }

    #[test]
    fn test_battery_info() {
        let mut m = SystemMetrics::default();
        m.battery_percent = Some(88);
        m.battery_charging = Some(true);
        m.battery_plugged = Some(true);
        m.dc_in_power_w = Some(65.0);

        assert!(m.has_battery());
        assert!(m.is_charging());
        assert!(m.is_plugged());

        let bat = m.battery_info();
        assert_eq!(bat.percent, Some(88));
        assert_eq!(bat.is_charging, Some(true));
        assert_eq!(bat.is_plugged, Some(true));
        assert_eq!(bat.dc_in_w, Some(65.0));
    }

    #[test]
    fn test_per_core_and_gpu_mapping_from_macmon() {
        let raw = Metrics {
            temp: TempMetrics {
                cpu_temp_avg: Some(46.5),
                gpu_temp_avg: Some(41.2),
            },
            cpu_active_ratio: 0.32,
            cpu_tiers: vec![
                CpuTierMetrics {
                    label: "E".into(),
                    freq_mhz: 2400,
                    scaled_ratio: 0.20,
                    active_ratio: 0.25,
                    // Intentionally out of order to verify sorting & sequential E0..E5 labels
                    cores: vec![
                        CpuCoreMetrics {
                            die_id: 0,
                            core_id: 2,
                            freq_mhz: 2400,
                            scaled_ratio: 0.22,
                            active_ratio: 0.30,
                        },
                        CpuCoreMetrics {
                            die_id: 0,
                            core_id: 0,
                            freq_mhz: 1800,
                            scaled_ratio: 0.12,
                            active_ratio: 0.15,
                        },
                        CpuCoreMetrics {
                            die_id: 0,
                            core_id: 1,
                            freq_mhz: 2100,
                            scaled_ratio: 0.18,
                            active_ratio: 0.25,
                        },
                    ],
                },
                CpuTierMetrics {
                    label: "P".into(),
                    freq_mhz: 4100,
                    scaled_ratio: 0.45,
                    active_ratio: 0.50,
                    cores: vec![
                        CpuCoreMetrics {
                            die_id: 0,
                            core_id: 0,
                            freq_mhz: 4100,
                            scaled_ratio: 0.55,
                            active_ratio: 0.60,
                        },
                        CpuCoreMetrics {
                            die_id: 0,
                            core_id: 1,
                            freq_mhz: 3900,
                            scaled_ratio: 0.35,
                            active_ratio: 0.40,
                        },
                    ],
                },
            ],
            gpu_freq_mhz: 1398,
            gpu_active_ratio: 0.375,
            gpu_scaled_ratio: 0.28,
            uptime: Some(90_000),
            ..Default::default()
        };

        let m = SystemMetrics::from_macmon_with_hardware(
            &raw,
            Some("Mac16,12".into()),
            Some("Apple M4".into()),
        );

        assert_eq!(m.tiers.len(), 2);
        assert_eq!(m.tiers[0].label, "E");
        assert_eq!(m.tiers[0].cores.len(), 3);
        let e_labels: Vec<&str> = m.tiers[0].cores.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(e_labels, vec!["E0", "E1", "E2"]);
        assert_eq!(m.tiers[0].cores[0].core_id, 0);
        assert_eq!(m.tiers[0].cores[0].freq_mhz, 1800);
        assert!((m.tiers[0].cores[0].load_pct - 15.0).abs() < 0.01);
        assert!((m.tiers[0].cores[0].scaled_pct - 12.0).abs() < 0.01);

        let p_labels: Vec<&str> = m.tiers[1].cores.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(p_labels, vec!["P0", "P1"]);
        assert_eq!(m.tiers[1].cores[0].tier, "P");
        assert!((m.tiers[1].cores[0].load_pct - 60.0).abs() < 0.01);

        assert_eq!(m.all_cores().len(), 5);
        assert!((m.e_core_load_pct() - 25.0).abs() < 0.01);
        assert!((m.p_core_load_pct() - 50.0).abs() < 0.01);

        assert_eq!(m.gpu_freq_mhz, 1398);
        assert!((m.gpu_load_pct - 37.5).abs() < 0.01);
        assert!((m.gpu_scaled_pct - 28.0).abs() < 0.01);
        assert_eq!(m.uptime_secs, Some(90_000));
    }

    #[test]
    fn test_smc_and_iohid_thermal_classification() {
        // SMC keys across M1/M2/M3/M4
        assert_eq!(classify_smc_key("Te05"), Some(SensorCategory::CpuECluster));
        assert_eq!(classify_smc_key("Te0L"), Some(SensorCategory::CpuECluster));
        assert_eq!(classify_smc_key("Tp01"), Some(SensorCategory::CpuPCluster));
        assert_eq!(classify_smc_key("Tp0b"), Some(SensorCategory::CpuPCluster));
        assert_eq!(classify_smc_key("Tc0a"), Some(SensorCategory::CpuOther));
        assert_eq!(classify_smc_key("TCMz"), Some(SensorCategory::CpuOther));
        assert_eq!(classify_smc_key("TCHP"), None);
        assert_eq!(classify_smc_key("Tg05"), Some(SensorCategory::Gpu));
        assert_eq!(classify_smc_key("Tg0f"), Some(SensorCategory::Gpu));
        assert_eq!(classify_smc_key("Ts0S"), Some(SensorCategory::Soc));
        assert_eq!(classify_smc_key("Ts1S"), Some(SensorCategory::Soc));
        assert_eq!(classify_smc_key("Ts0P"), Some(SensorCategory::Other));
        assert_eq!(classify_smc_key("TB0T"), Some(SensorCategory::Battery));
        assert_eq!(classify_smc_key("TB2T"), Some(SensorCategory::Battery));
        assert_eq!(classify_smc_key("TN0H"), Some(SensorCategory::Storage));
        assert_eq!(classify_smc_key("TH0a"), Some(SensorCategory::Storage));
        assert_eq!(classify_smc_key("F0Ac"), None);
        assert_eq!(classify_smc_key("Tp0"), None);

        // IOHID sensor names
        assert_eq!(
            classify_iohid_sensor("eACC MTR Temp Sensor0"),
            Some(SensorCategory::CpuECluster)
        );
        assert_eq!(
            classify_iohid_sensor("pACC MTR Temp Sensor4"),
            Some(SensorCategory::CpuPCluster)
        );
        assert_eq!(
            classify_iohid_sensor("GPU MTR Temp Sensor1"),
            Some(SensorCategory::Gpu)
        );
        assert_eq!(
            classify_iohid_sensor("SOC MTR Temp Sensor0"),
            Some(SensorCategory::Soc)
        );
        assert_eq!(
            classify_iohid_sensor("PMU tdie1"),
            Some(SensorCategory::Soc)
        );
        assert_eq!(
            classify_iohid_sensor("gas gauge battery"),
            Some(SensorCategory::Battery)
        );
        assert_eq!(
            classify_iohid_sensor("NAND CH0 temp"),
            Some(SensorCategory::Storage)
        );
    }

    #[test]
    fn test_thermal_filtering_dedup_and_summary() {
        let readings = vec![
            // Bogus readings to filter out
            ("Tp00".into(), SensorCategory::CpuPCluster, 0.0),
            ("Tp99".into(), SensorCategory::CpuPCluster, 5.0),
            ("Tp98".into(), SensorCategory::CpuPCluster, 125.0),
            ("Tp97".into(), SensorCategory::CpuPCluster, f32::NAN),
            ("Tp96".into(), SensorCategory::CpuPCluster, -10.0),
            // Valid readings + duplicate key
            ("Tp01".into(), SensorCategory::CpuPCluster, 50.0),
            ("Tp01".into(), SensorCategory::CpuPCluster, 90.0), // duplicate ignored
            ("Tp05".into(), SensorCategory::CpuPCluster, 60.0),
            ("Te05".into(), SensorCategory::CpuECluster, 44.0),
            ("Te0L".into(), SensorCategory::CpuECluster, 46.0),
            ("Tg05".into(), SensorCategory::Gpu, 42.0),
            ("Ts0S".into(), SensorCategory::Soc, 40.0),
            ("TB0T".into(), SensorCategory::Battery, 31.5),
            ("TH0a".into(), SensorCategory::Storage, 36.0),
        ];

        let summary = summarize_thermal_readings(&readings);
        assert_eq!(summary.p_cluster_temp, Some(55.0));
        assert_eq!(summary.e_cluster_temp, Some(45.0));
        assert_eq!(summary.cpu_temp_max, Some(60.0));
        assert_eq!(summary.cpu_temp_avg, Some(50.0));
        assert_eq!(summary.gpu_temp_avg, Some(42.0));
        assert_eq!(summary.soc_temp, Some(40.0));
        assert_eq!(summary.battery_temp, Some(31.5));
        assert_eq!(summary.nand_temp, Some(36.0));
        assert_eq!(summary.sensors.len(), 6);
        assert_eq!(summary.sensors[0].name, "CPU P-Cluster");
        assert_eq!(summary.sensors[0].raw_key, "Tp05");
        assert_eq!(summary.sensors[1].name, "CPU E-Cluster");
        assert_eq!(summary.sensors[2].name, "GPU");
        assert_eq!(summary.sensors[3].name, "SoC / Die");
        assert_eq!(summary.sensors[4].name, "Battery");
        assert_eq!(summary.sensors[5].name, "NAND / SSD");

        let mut metrics = SystemMetrics {
            cpu_temp: Some(62.0),
            ..Default::default()
        };
        metrics.apply_thermal_summary(summary);
        assert_eq!(metrics.cpu_temp_max, Some(62.0));
        assert_eq!(metrics.p_cluster_temp, Some(55.0));
        assert_eq!(metrics.e_cluster_temp, Some(45.0));
        assert_eq!(metrics.gpu_temp, Some(42.0));
        assert_eq!(metrics.soc_temp, Some(40.0));
        assert_eq!(metrics.battery_temp, Some(31.5));
        assert_eq!(metrics.nand_temp, Some(36.0));
    }

    #[test]
    fn test_format_title_and_format_title_with_config() {
        let m = SystemMetrics {
            cpu_temp: Some(42.0),
            cpu_load_pct: 12.4,
            soc_power_w: 6.4,
            ram_used_bytes: (8.2 * 1024.0 * 1024.0 * 1024.0) as u64,
            ram_total_bytes: 16 * 1024 * 1024 * 1024,
            swap_used_bytes: 128 * 1024 * 1024,
            ..Default::default()
        };

        // Default temperature-only menu bar styles (narrow footprint for notched displays)
        assert_eq!(m.format_title(DisplayStyle::Compact), "42°C");
        assert_eq!(m.format_title(DisplayStyle::WithIcons), "🌡 42°C");
        assert_eq!(m.format_title(DisplayStyle::Minimal), "42°");
        assert_eq!(m.format_title(DisplayStyle::Detailed), "CPU: 42°C");

        // Multi-metric menu bar styles when CPU Load, RAM, and Swap are explicitly enabled
        let full_mb = MenuBarConfig {
            show_temp: true,
            show_cpu_load: true,
            show_ram: true,
            show_swap: true,
            show_power: false,
            show_mini_graph: true,
        };
        let mut cfg_full = AppConfig {
            style: DisplayStyle::Compact,
            menubar: full_mb,
            ..Default::default()
        };
        assert_eq!(m.format_title_with_config(&cfg_full), "42°C  12%  8.2G (128MS)");
        cfg_full.style = DisplayStyle::WithIcons;
        assert_eq!(
            m.format_title_with_config(&cfg_full),
            "🌡 42°C  ⚡ 12%  🧠 8.2G (128MS)"
        );
        cfg_full.style = DisplayStyle::Minimal;
        assert_eq!(m.format_title_with_config(&cfg_full), "42° 12% 8G (128MS)");
        cfg_full.style = DisplayStyle::Detailed;
        assert_eq!(
            m.format_title_with_config(&cfg_full),
            "CPU: 42°C 12% | RAM: 8.2G (128MS)"
        );

        // Fahrenheit + power enabled + swap hidden
        let cfg_f = AppConfig {
            style: DisplayStyle::Compact,
            temp_unit: TempUnit::Fahrenheit,
            menubar: MenuBarConfig {
                show_temp: true,
                show_cpu_load: true,
                show_ram: true,
                show_swap: false,
                show_power: true,
                show_mini_graph: true,
            },
            ..Default::default()
        };
        assert_eq!(m.format_title_with_config(&cfg_f), "108°F  12%  8.2G  6.4W");

        // Detailed with only power enabled
        let cfg_power = AppConfig {
            style: DisplayStyle::Detailed,
            menubar: MenuBarConfig {
                show_temp: false,
                show_cpu_load: false,
                show_ram: false,
                show_swap: false,
                show_power: true,
                show_mini_graph: false,
            },
            ..Default::default()
        };
        assert_eq!(m.format_title_with_config(&cfg_power), "PWR: 6.4W");

        // All text toggles off, mini-graph on -> empty string
        let cfg_graph_only = AppConfig {
            menubar: MenuBarConfig {
                show_temp: false,
                show_cpu_load: false,
                show_ram: false,
                show_swap: false,
                show_power: false,
                show_mini_graph: true,
            },
            ..Default::default()
        };
        assert_eq!(m.format_title_with_config(&cfg_graph_only), "");

        // Everything off -> fallback "MacMon"
        let cfg_all_off = AppConfig {
            menubar: MenuBarConfig {
                show_temp: false,
                show_cpu_load: false,
                show_ram: false,
                show_swap: false,
                show_power: false,
                show_mini_graph: false,
            },
            ..Default::default()
        };
        assert_eq!(m.format_title_with_config(&cfg_all_off), "MacMon");
    }

    #[test]
    fn test_hardware_and_vm_stats() {
        let (model, chip) = get_hardware_info();
        println!("Hardware info: model={:?}, chip={:?}", model, chip);
        assert!(model.is_some() || chip.is_some());

        let vm = get_vm_details();
        assert!(vm.is_some(), "get_vm_details should succeed on macOS");
        let vm = vm.unwrap();
        assert!(vm.wired_bytes > 0);
        assert!(vm.active_bytes > 0);

        let uptime = get_uptime_secs();
        assert!(uptime.is_some_and(|u| u > 0), "uptime should be positive on macOS");
    }

    #[test]
    fn test_collector_sample() {
        let mut collector = Collector::new();
        let m = collector.sample(50);
        println!(
            "Sampled metrics: CPU load={:.1}%, cores={}, GPU={:.1}% @ {} MHz, RAM={:.2} GB / {:.2} GB, sensors={}",
            m.cpu_load_pct,
            m.all_cores().len(),
            m.gpu_load_pct,
            m.gpu_freq_mhz,
            m.ram_used_gb(),
            m.ram_total_gb(),
            m.thermal_sensors.len(),
        );
        assert!(m.ram_total_bytes > 0);
        assert!(m.uptime_secs.is_some());
    }

    #[test]
    fn test_collector_sample_now() {
        let mut collector = Collector::new();
        let m1 = collector.sample_now();
        assert!(m1.ram_total_bytes > 0);
        assert!(m1.uptime_secs.is_some());

        std::thread::sleep(Duration::from_millis(30));
        let start = Instant::now();
        let m2 = collector.sample_now();
        // Subsequent sample_now must return immediately without artificial warmup sleep
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "subsequent sample_now took {:?}",
            start.elapsed()
        );
        assert!(m2.ram_total_bytes > 0);
    }
}
