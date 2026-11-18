#![allow(dead_code)]

use crate::config::DisplayStyle;
use macmon::{Metrics, Sampler};

#[derive(Debug, Clone, PartialEq)]
pub struct TierInfo {
    pub label: String,
    pub freq_mhz: u32,
    pub load_pct: f32,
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

    // Temperatures
    pub cpu_temp: Option<f32>,
    pub gpu_temp: Option<f32>,

    // CPU load & tiers
    pub cpu_load_pct: f32,
    pub tiers: Vec<TierInfo>,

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
            cpu_temp: None,
            gpu_temp: None,
            cpu_load_pct: 0.0,
            tiers: Vec::new(),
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
            .map(|t| TierInfo {
                label: t.label.clone(),
                freq_mhz: t.freq_mhz,
                load_pct: (t.active_ratio * 100.0).clamp(0.0, 100.0),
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

        Self {
            mac_model,
            chip_name,
            cpu_temp: m.temp.cpu_temp_avg,
            gpu_temp: m.temp.gpu_temp_avg,
            cpu_load_pct: (m.cpu_active_ratio * 100.0).clamp(0.0, 100.0),
            tiers,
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

    pub fn format_title(&self, style: DisplayStyle) -> String {
        let temp_str = match self.cpu_temp {
            Some(t) => format!("{:.0}°C", t),
            None => "--°C".to_string(),
        };

        let load_str = format!("{:.0}%", self.cpu_load_pct.round());
        let ram_str = format!("{:.1}G", self.ram_used_gb());

        let swap_extra = if self.swap_used_bytes > (50 * 1024 * 1024) {
            format!(" ({:.0}MS)", self.swap_used_mb())
        } else {
            String::new()
        };

        match style {
            DisplayStyle::Compact => {
                format!("{}  {}  {}{}", temp_str, load_str, ram_str, swap_extra)
            }
            DisplayStyle::WithIcons => {
                format!("🌡 {}  ⚡ {}  🧠 {}{}", temp_str, load_str, ram_str, swap_extra)
            }
            DisplayStyle::Minimal => {
                let temp_short = match self.cpu_temp {
                    Some(t) => format!("{:.0}°", t),
                    None => "--°".to_string(),
                };
                let ram_short = format!("{:.0}G", self.ram_used_gb());
                format!("{} {} {}{}", temp_short, load_str, ram_short, swap_extra)
            }
            DisplayStyle::Detailed => {
                format!(
                    "CPU: {} {} | RAM: {}{}",
                    temp_str, load_str, ram_str, swap_extra
                )
            }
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
    mac_model: Option<String>,
    chip_name: Option<String>,
    prev_cpu_ticks: Option<[u32; 4]>,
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
        let (mac_model, chip_name) = get_hardware_info();
        let prev_cpu_ticks = get_host_cpu_ticks();
        Self {
            sampler,
            mac_model,
            chip_name,
            prev_cpu_ticks,
        }
    }

    pub fn sample(&mut self, sample_duration_ms: u32) -> SystemMetrics {
        if let Some(ref mut s) = self.sampler {
            match s.get_metrics(sample_duration_ms) {
                Ok(metrics) => {
                    return SystemMetrics::from_macmon_with_hardware(
                        &metrics,
                        self.mac_model.clone(),
                        self.chip_name.clone(),
                    );
                }
                Err(e) => {
                    eprintln!("[macmon] Warning: sample error: {e}");
                }
            }
        }

        self.fallback_sample(sample_duration_ms)
    }

    fn fallback_sample(&mut self, sample_duration_ms: u32) -> SystemMetrics {
        if sample_duration_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(sample_duration_ms as u64));
        }

        let mut m = SystemMetrics::default();
        m.mac_model = self.mac_model.clone();
        m.chip_name = self.chip_name.clone();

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
    fn test_hardware_and_vm_stats() {
        let (model, chip) = get_hardware_info();
        println!("Hardware info: model={:?}, chip={:?}", model, chip);
        assert!(model.is_some() || chip.is_some());

        let vm = get_vm_details();
        assert!(vm.is_some(), "get_vm_details should succeed on macOS");
        let vm = vm.unwrap();
        assert!(vm.wired_bytes > 0);
        assert!(vm.active_bytes > 0);
    }

    #[test]
    fn test_collector_sample() {
        let mut collector = Collector::new();
        let m = collector.sample(50);
        println!("Sampled metrics: CPU load={:.1}%, RAM={:.2} GB / {:.2} GB",
            m.cpu_load_pct, m.ram_used_gb(), m.ram_total_gb());
        assert!(m.ram_total_bytes > 0);
    }
}
