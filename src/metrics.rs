use crate::config::DisplayStyle;
use macmon::{Metrics, Sampler};

#[derive(Debug, Clone)]
pub struct TierInfo {
    pub label: String,
    pub freq_mhz: u32,
    pub load_pct: f32,
}

#[derive(Debug, Clone)]
pub struct SystemMetrics {
    pub cpu_temp: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub cpu_load_pct: f32,
    pub tiers: Vec<TierInfo>,
    pub cpu_power_w: f32,
    pub soc_power_w: f32,
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_total_bytes: u64,
    pub memory_pressure_pct: Option<u8>,
}

impl Default for SystemMetrics {
    fn default() -> Self {
        Self {
            cpu_temp: None,
            gpu_temp: None,
            cpu_load_pct: 0.0,
            tiers: Vec::new(),
            cpu_power_w: 0.0,
            soc_power_w: 0.0,
            ram_used_bytes: 0,
            ram_total_bytes: 0,
            swap_used_bytes: 0,
            swap_total_bytes: 0,
            memory_pressure_pct: None,
        }
    }
}

impl SystemMetrics {
    pub fn from_macmon(m: &Metrics) -> Self {
        let tiers: Vec<TierInfo> = m
            .cpu_tiers
            .iter()
            .map(|t| TierInfo {
                label: t.label.clone(),
                freq_mhz: t.freq_mhz,
                load_pct: (t.active_ratio * 100.0).clamp(0.0, 100.0),
            })
            .collect();

        Self {
            cpu_temp: m.temp.cpu_temp_avg,
            gpu_temp: m.temp.gpu_temp_avg,
            cpu_load_pct: (m.cpu_active_ratio * 100.0).clamp(0.0, 100.0),
            tiers,
            cpu_power_w: m.cpu_power as f32,
            soc_power_w: m.chip_power as f32,
            ram_used_bytes: m.memory.ram_usage,
            ram_total_bytes: m.memory.ram_total,
            swap_used_bytes: m.memory.swap_usage,
            swap_total_bytes: m.memory.swap_total,
            memory_pressure_pct: m.memory.pressure_percent,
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

pub struct Collector {
    sampler: Option<Sampler>,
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
        Self { sampler }
    }

    pub fn sample(&mut self, sample_duration_ms: u32) -> SystemMetrics {
        if let Some(ref mut s) = self.sampler {
            match s.get_metrics(sample_duration_ms) {
                Ok(metrics) => return SystemMetrics::from_macmon(&metrics),
                Err(e) => {
                    eprintln!("[macmon] Warning: sample error: {e}");
                }
            }
        }

        Self::fallback_sample()
    }

    fn fallback_sample() -> SystemMetrics {
        let mut m = SystemMetrics::default();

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
