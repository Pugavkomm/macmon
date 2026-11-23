//! Self-contained view-model contract for MacMon v2.0.0 graphical rendering.
//!
//! Kept independent of `metrics`/`history`/`config` internals so `tray` can
//! translate live telemetry into `DashboardSnapshot` with a thin adapter and
//! `graphics` can render and test completely standalone.

/// Visual color theme style for graphical surfaces and multi-series charts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeStyle {
    #[default]
    Default,
    Grayscale,
}

/// Temperature display scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TempScale {
    #[default]
    Celsius,
    Fahrenheit,
}

impl TempScale {
    #[inline]
    pub fn convert(self, celsius: f32) -> f32 {
        match self {
            TempScale::Celsius => celsius,
            TempScale::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
        }
    }

    #[inline]
    pub fn convert_delta(self, delta_celsius: f32) -> f32 {
        match self {
            TempScale::Celsius => delta_celsius,
            TempScale::Fahrenheit => delta_celsius * 9.0 / 5.0,
        }
    }

    #[inline]
    pub fn symbol(self) -> &'static str {
        match self {
            TempScale::Celsius => "°C",
            TempScale::Fahrenheit => "°F",
        }
    }

    pub fn format_temp(self, celsius: f32) -> String {
        format!("{:.1}{}", self.convert(celsius), self.symbol())
    }

    pub fn format_temp_short(self, celsius: f32) -> String {
        format!("{:.0}°", self.convert(celsius).round())
    }
}

/// Which graphical dropdown sections and chart sub-views are enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderVisibility {
    pub show_charts: bool,
    pub show_per_core: bool,
    pub show_thermals: bool,
    pub show_memory: bool,
    pub show_activity: bool,
    pub show_processes: bool,
    pub show_forecast: bool,
    pub show_silicon_die: bool,
    pub show_battery_vampire: bool,
}

impl Default for RenderVisibility {
    fn default() -> Self {
        Self {
            show_charts: true,
            show_per_core: true,
            show_thermals: true,
            show_memory: true,
            show_activity: true,
            show_processes: true,
            show_forecast: false,
            show_silicon_die: false,
            show_battery_vampire: false,
        }
    }
}

/// Individual CPU core sample (e.g. `E0..E5`, `P0..P3` on Apple M4).
#[derive(Debug, Clone, PartialEq)]
pub struct CoreSample {
    pub label: String,
    pub tier: String,
    pub load_pct: f32,
    pub freq_mhz: u32,
}

impl CoreSample {
    pub fn is_efficiency(&self) -> bool {
        let t = self.tier.trim();
        t.starts_with('E')
            || t.starts_with('e')
            || self.label.starts_with('E')
            || self.label.starts_with('e')
    }

    pub fn freq_ghz_short(&self) -> String {
        if self.freq_mhz == 0 {
            "--".to_string()
        } else {
            format!("{:.1}G", self.freq_mhz as f64 / 1000.0)
        }
    }
}

/// Individual thermal sensor reading (always stored in °C; converted on display).
#[derive(Debug, Clone, PartialEq)]
pub struct SensorSample {
    pub name: String,
    pub temp_c: f32,
}

/// Individual fan telemetry reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanSample {
    pub name: String,
    pub rpm: u32,
    pub max_rpm: Option<u32>,
}

/// Chronological (oldest -> newest) rolling history series for all charts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistorySeries {
    pub cpu_load: Vec<f32>,
    pub p_core_load: Vec<f32>,
    pub e_core_load: Vec<f32>,
    pub gpu_load: Vec<f32>,
    pub cpu_temp_c: Vec<f32>,
    pub gpu_temp_c: Vec<f32>,
    pub ram_pct: Vec<f32>,
    pub memory_pressure: Vec<f32>,
    pub soc_power_w: Vec<f32>,
    pub disk_read_bps: Vec<f32>,
    pub disk_write_bps: Vec<f32>,
    pub net_in_bps: Vec<f32>,
    pub net_out_bps: Vec<f32>,
}

/// Memory, Mach VM breakdown, swap, and GPU VRAM telemetry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemorySnapshot {
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_pct: f32,
    pub pressure_pct: Option<u8>,
    pub wired_gb: f64,
    pub active_gb: f64,
    pub compressed_gb: f64,
    pub free_gb: f64,
    pub swap_used_mb: f64,
    pub swap_total_mb: f64,
    pub gpu_vram_in_use_gb: Option<f64>,
    pub gpu_vram_alloc_gb: Option<f64>,
}

/// Individual process telemetry sample for the Top Processes card.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSample {
    pub pid: i32,
    pub name: String,
    pub cpu_pct: f32,
    pub mem_bytes: u64,
}

/// Extended battery health & USB-PD charging details.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BatteryHealthSnapshot {
    pub health_pct: Option<f32>,
    pub cycle_count: Option<u32>,
    pub time_to_empty_mins: Option<u32>,
    pub time_to_full_mins: Option<u32>,
    pub adapter_watts: Option<u32>,
    pub net_power_w: Option<f32>,
    pub fully_charged: bool,
}

/// Power rails, fans, battery, disk, and network telemetry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivitySnapshot {
    pub soc_power_w: f32,
    pub sys_power_w: f32,
    pub cpu_power_w: f32,
    pub gpu_power_w: f32,
    pub ane_power_w: f32,
    pub ram_power_w: f32,
    pub dc_in_power_w: Option<f32>,
    pub fans: Vec<FanSample>,
    pub battery_percent: Option<u8>,
    pub battery_charging: bool,
    pub battery_plugged: bool,
    pub battery_details: Option<BatteryHealthSnapshot>,
    pub disk_read_bps: u64,
    pub disk_write_bps: u64,
    pub net_in_bps: u64,
    pub net_out_bps: u64,
}

/// Summary of current, 5-minute predicted value, and rolling forecast error for one metric.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForecastMetricSummary {
    pub current: f32,
    pub predicted_5m: f32,
    pub mae: Option<f32>,
    pub rmse: Option<f32>,
    pub delta_5m: f32,
}

/// Dual-zone past actual-vs-predicted and future +5m forecast timeline series.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForecastTimelineSeries {
    pub past_actual: Vec<f32>,
    pub past_predicted: Vec<Option<f32>>,
    pub future_predicted: Vec<f32>,
    pub future_low: Vec<f32>,
    pub future_high: Vec<f32>,
}

/// Complete 5-minute forecast and actual-vs-predicted comparison snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForecastSnapshot {
    pub enabled: bool,
    pub elapsed_secs: u32,
    pub comparison_lag_secs: u32,
    pub matured_pairs: usize,
    pub algorithm_name: String,
    pub cpu_load: ForecastMetricSummary,
    pub cpu_temp_c: Option<ForecastMetricSummary>,
    pub ram_pct: ForecastMetricSummary,
    pub soc_power_w: ForecastMetricSummary,
    pub cpu_timeline: ForecastTimelineSeries,
    pub temp_timeline: ForecastTimelineSeries,
}

/// Complete rendering snapshot for all native AppKit dashboard cards and HUD.
#[derive(Debug, Clone, PartialEq)]
pub struct DashboardSnapshot {
    pub app_version: String,
    pub chip_name: String,
    pub mac_model: Option<String>,
    pub uptime_secs: Option<u64>,

    // Processor & GPU
    pub cpu_load_pct: f32,
    pub gpu_load_pct: f32,
    pub gpu_freq_mhz: u32,
    pub cores: Vec<CoreSample>,

    // Thermals (in °C)
    pub cpu_temp_c: Option<f32>,
    pub cpu_temp_peak_c: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub sensors: Vec<SensorSample>,

    // Memory & Activity
    pub memory: MemorySnapshot,
    pub activity: ActivitySnapshot,

    // Lazy Top Processes
    pub top_cpu_processes: Vec<ProcessSample>,
    pub top_ram_processes: Vec<ProcessSample>,
    pub processes_warming_up: bool,

    // 5-Minute Forecast & Comparison
    pub forecast: ForecastSnapshot,

    // Silicon Die & Z-Score Anomaly Diagnostics
    pub diagnostics: DiagnosticsSnapshot,

    // Battery Vampires, Wakeups & Sleep Drain
    pub vampire: BatteryVampireSnapshot,

    // Rolling histories
    pub history: HistorySeries,

    // Display preferences
    pub visibility: RenderVisibility,
    pub temp_scale: TempScale,
    pub high_contrast_borders: bool,
    pub theme_style: ThemeStyle,
}

impl Default for DashboardSnapshot {
    fn default() -> Self {
        Self {
            app_version: "2.0.0".to_string(),
            chip_name: "Apple Silicon".to_string(),
            mac_model: None,
            uptime_secs: None,
            cpu_load_pct: 0.0,
            gpu_load_pct: 0.0,
            gpu_freq_mhz: 0,
            cores: Vec::new(),
            cpu_temp_c: None,
            cpu_temp_peak_c: None,
            gpu_temp_c: None,
            sensors: Vec::new(),
            memory: MemorySnapshot::default(),
            activity: ActivitySnapshot::default(),
            top_cpu_processes: Vec::new(),
            top_ram_processes: Vec::new(),
            processes_warming_up: false,
            forecast: ForecastSnapshot::default(),
            diagnostics: DiagnosticsSnapshot::default(),
            vampire: BatteryVampireSnapshot::default(),
            history: HistorySeries::default(),
            visibility: RenderVisibility::default(),
            temp_scale: TempScale::Celsius,
            high_contrast_borders: true,
            theme_style: ThemeStyle::Default,
        }
    }
}

/// Exportable anomaly badge for the Silicon Die card and HTML diagnostic report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnomalyBadgeSnapshot {
    pub label: String,
    pub detail: String,
    pub severity: u8, // 0=Info, 1=Warning, 2=Critical
    pub age_secs: u32,
}

/// Live workload, thermal headroom, efficiency score, and anomaly radar state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiagnosticsSnapshot {
    pub enabled: bool,
    pub workload_label: String,
    pub workload_level: u8, // 0=calm, 1=active, 2=warn, 3=critical
    pub thermal_headroom_c: Option<f32>,
    pub throttle_risk: u8, // 0=Optimal, 1=Warm, 2=Throttling Risk
    pub efficiency_score: u8, // 0..100
    pub active_anomalies: usize,
    pub latest_anomaly: Option<AnomalyBadgeSnapshot>,
    pub anomalies: Vec<AnomalyBadgeSnapshot>,
}

/// Per-process energy impact, wakeups, and estimated power draw snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VampireProcessSnapshot {
    pub pid: i32,
    pub name: String,
    pub energy_impact: f32,
    pub cpu_pct: f32,
    pub pkg_wakeups_per_sec: f32,
    pub intr_wakeups_per_sec: f32,
    pub disk_mb_per_sec: f32,
    pub est_watts: f32,
    pub preventing_sleep: bool,
    pub tag_label: String,
    pub severity: u8, // 0=normal, 1=moderate/wakeup, 2=heavy/blocker
}

/// Active display/system sleep assertion holding Mac awake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SleepBlockerSnapshot {
    pub pid: i32,
    pub name: String,
    pub scope: String,
    pub reason: String,
}

/// Recorded sleep interval duration, wake trigger, DarkWakes, and battery drain.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SleepDrainSnapshot {
    pub duration_secs: u64,
    pub wake_reason: String,
    pub drain_pct: Option<u8>,
    pub drain_mah: Option<u32>,
    pub drain_pct_per_hr: Option<f32>,
    pub on_battery: bool,
    pub dark_wakes_delta: Option<u32>,
    pub high_sleep_drain: bool,
}

/// Complete Battery Vampire & Wakeups Tracker snapshot for UI card & HTML report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatteryVampireSnapshot {
    pub enabled: bool,
    pub ready: bool,
    pub total_pkg_wakeups_per_sec: f32,
    pub total_intr_wakeups_per_sec: f32,
    pub top_vampires: Vec<VampireProcessSnapshot>,
    pub sleep_blockers: Vec<SleepBlockerSnapshot>,
    pub last_sleep: Option<SleepDrainSnapshot>,
    pub sleep_count: Option<u32>,
    pub dark_wake_count: Option<u32>,
    pub user_wake_count: Option<u32>,
}

/// Identifies each of the 9 custom `NSView` dashboard cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(isize)]
pub enum CardKind {
    Header = 0,
    Cpu = 1,
    Thermal = 2,
    Memory = 3,
    Activity = 4,
    Processes = 5,
    Forecast = 6,
    SiliconDie = 7,
    BatteryVampire = 8,
}

impl CardKind {
    pub const COUNT: usize = 9;

    pub const ALL: [CardKind; Self::COUNT] = [
        CardKind::Header,
        CardKind::Cpu,
        CardKind::Thermal,
        CardKind::Memory,
        CardKind::Activity,
        CardKind::Processes,
        CardKind::Forecast,
        CardKind::SiliconDie,
        CardKind::BatteryVampire,
    ];

    pub fn as_tag(self) -> isize {
        self as isize
    }

    pub fn from_tag(tag: isize) -> Option<Self> {
        match tag {
            0 => Some(CardKind::Header),
            1 => Some(CardKind::Cpu),
            2 => Some(CardKind::Thermal),
            3 => Some(CardKind::Memory),
            4 => Some(CardKind::Activity),
            5 => Some(CardKind::Processes),
            6 => Some(CardKind::Forecast),
            7 => Some(CardKind::SiliconDie),
            8 => Some(CardKind::BatteryVampire),
            _ => None,
        }
    }

    pub fn is_visible(self, vis: RenderVisibility) -> bool {
        match self {
            CardKind::Header | CardKind::Cpu => true,
            CardKind::Thermal => vis.show_thermals,
            CardKind::Memory => vis.show_memory,
            CardKind::Activity => vis.show_activity,
            CardKind::Processes => vis.show_processes,
            CardKind::Forecast => vis.show_forecast,
            CardKind::SiliconDie => vis.show_silicon_die,
            CardKind::BatteryVampire => vis.show_battery_vampire,
        }
    }
}

/// Formats resident memory bytes compactly (`"2.4G"`, `"420M"`, `"12M"`).
pub fn format_mem_short(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1}G", b / GB)
    } else if b >= MB {
        format!("{:.0}M", (b / MB).round())
    } else if bytes >= 1024 {
        format!("{}K", bytes / 1024)
    } else {
        format!("{}B", bytes)
    }
}

/// Formats minutes duration compactly (`"4h 41m"`, `"45m"`).
pub fn format_minutes_short(mins: u32) -> String {
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format!("{}h {}m", h, m)
    } else {
        format!("{}m", m)
    }
}

/// Formats sleep duration in seconds compactly (`"6h 42m"`, `"18m"`, `"45s"`).
pub fn format_sleep_duration_compact(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{}s", secs)
    }
}

/// Formats per-process estimated wattage compactly (`"4.2W"`, `"310mW"`, `"<0.1W"`).
pub fn format_watts_compact(watts: f32) -> String {
    let w = if watts.is_finite() { watts.max(0.0) } else { 0.0 };
    if w >= 1.0 {
        format!("{:.1}W", w)
    } else if w >= 0.05 {
        format!("{:.0}mW", (w * 1000.0).round())
    } else {
        "<0.1W".to_string()
    }
}

/// Formats per-second wakeup counts compactly (`"1.4k/s"`, `"142/s"`).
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

/// Formats uptime seconds into a compact human string (e.g. `"2d 4h"`, `"5h 18m"`, `"42m"`).
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{}d {}h", days, hours)
    } else if hours > 0 {
        format!("{}h {}m", hours, mins)
    } else {
        format!("{}m", mins.max(1))
    }
}

/// Formats byte/sec rates compactly for tight card columns (e.g. `"14.2 MB/s"`, `"840 KB/s"`).
pub fn format_rate_compact(bytes_per_sec: u64) -> String {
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

/// Formats a swap quantity in MB into either MB or GB cleanly.
pub fn format_swap_mb(mb: f64) -> String {
    if !mb.is_finite() || mb <= 0.0 {
        "0 MB".to_string()
    } else if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{:.0} MB", mb)
    }
}

impl DashboardSnapshot {
    /// Realistic Apple M4 (6 E-cores + 4 P-cores, 16 GB RAM, 60-sample curves)
    /// snapshot for tests and preview rendering.
    pub fn sample_apple_m4() -> Self {
        let n = 60usize;
        let mut cpu_load = Vec::with_capacity(n);
        let mut p_core_load = Vec::with_capacity(n);
        let mut e_core_load = Vec::with_capacity(n);
        let mut gpu_load = Vec::with_capacity(n);
        let mut cpu_temp_c = Vec::with_capacity(n);
        let mut gpu_temp_c = Vec::with_capacity(n);
        let mut ram_pct = Vec::with_capacity(n);
        let mut memory_pressure = Vec::with_capacity(n);
        let mut soc_power_w = Vec::with_capacity(n);
        let mut disk_read_bps = Vec::with_capacity(n);
        let mut disk_write_bps = Vec::with_capacity(n);
        let mut net_in_bps = Vec::with_capacity(n);
        let mut net_out_bps = Vec::with_capacity(n);

        for i in 0..n {
            let t = i as f32 / (n as f32 - 1.0);
            let wave1 = (t * 9.5).sin();
            let wave2 = (t * 17.0 + 0.8).cos();
            let burst = if (34..46).contains(&i) {
                let b = ((i - 34) as f32 / 12.0 * std::f32::consts::PI).sin();
                b * 28.0
            } else {
                0.0
            };

            let p = (34.0 + wave1 * 12.0 + wave2 * 6.0 + burst).clamp(6.0, 94.0);
            let e = (24.0 + (t * 7.2 + 1.2).sin() * 9.0 + wave2 * 4.0 + burst * 0.45)
                .clamp(5.0, 82.0);
            let total = (p * 0.55 + e * 0.45).clamp(5.0, 96.0);
            let g = (14.0 + (t * 11.0 + 2.0).sin() * 8.0 + burst * 0.55).clamp(2.0, 75.0);

            let ct = (44.0 + total * 0.24 + (t * 4.0).sin() * 2.5).clamp(34.0, 84.0);
            let gt = (39.5 + g * 0.18 + (t * 3.2 + 0.5).cos() * 1.8).clamp(32.0, 78.0);

            let r = (56.0 + t * 4.2 + (t * 5.0).sin() * 1.6).clamp(20.0, 92.0);
            let pr = (22.0 + t * 3.5 + (t * 6.2).cos() * 2.5).clamp(10.0, 80.0);

            let pw = (4.6 + total * 0.11 + g * 0.05).clamp(2.2, 22.0);

            let dr = 4.5e6_f32 + (t * 14.0).sin().abs() * 28.0e6_f32 + burst * 1.2e6_f32;
            let dw = 1.8e6_f32 + (t * 11.0 + 1.0).cos().abs() * 11.0e6_f32;
            let ni = 2.1e6_f32 + (t * 12.5).sin().abs() * 14.5e6_f32 + burst * 0.4e6_f32;
            let no = 0.4e6_f32 + (t * 16.0 + 0.6).cos().abs() * 2.8e6_f32;

            cpu_load.push(total);
            p_core_load.push(p);
            e_core_load.push(e);
            gpu_load.push(g);
            cpu_temp_c.push(ct);
            gpu_temp_c.push(gt);
            ram_pct.push(r);
            memory_pressure.push(pr);
            soc_power_w.push(pw);
            disk_read_bps.push(dr);
            disk_write_bps.push(dw);
            net_in_bps.push(ni);
            net_out_bps.push(no);
        }

        let cores = vec![
            CoreSample { label: "E0".into(), tier: "E".into(), load_pct: 38.0, freq_mhz: 2592 },
            CoreSample { label: "E1".into(), tier: "E".into(), load_pct: 31.0, freq_mhz: 2592 },
            CoreSample { label: "E2".into(), tier: "E".into(), load_pct: 26.0, freq_mhz: 2304 },
            CoreSample { label: "E3".into(), tier: "E".into(), load_pct: 22.0, freq_mhz: 2304 },
            CoreSample { label: "E4".into(), tier: "E".into(), load_pct: 19.0, freq_mhz: 1968 },
            CoreSample { label: "E5".into(), tier: "E".into(), load_pct: 16.0, freq_mhz: 1968 },
            CoreSample { label: "P0".into(), tier: "P".into(), load_pct: 64.0, freq_mhz: 4056 },
            CoreSample { label: "P1".into(), tier: "P".into(), load_pct: 48.0, freq_mhz: 3840 },
            CoreSample { label: "P2".into(), tier: "P".into(), load_pct: 33.0, freq_mhz: 3312 },
            CoreSample { label: "P3".into(), tier: "P".into(), load_pct: 21.0, freq_mhz: 2880 },
        ];

        let sensors = vec![
            SensorSample { name: "CPU P-Cluster".into(), temp_c: 58.6 },
            SensorSample { name: "CPU E-Cluster".into(), temp_c: 44.8 },
            SensorSample { name: "GPU Die".into(), temp_c: 43.2 },
            SensorSample { name: "SoC Package".into(), temp_c: 46.1 },
            SensorSample { name: "NAND / SSD".into(), temp_c: 38.4 },
            SensorSample { name: "Battery".into(), temp_c: 32.5 },
        ];

        Self {
            app_version: "2.0.0".to_string(),
            chip_name: "Apple M4".to_string(),
            mac_model: Some("Mac16,12".to_string()),
            uptime_secs: Some(2 * 86_400 + 4 * 3_600 + 18 * 60),
            cpu_load_pct: 31.8,
            gpu_load_pct: 16.4,
            gpu_freq_mhz: 1120,
            cores,
            cpu_temp_c: Some(49.2),
            cpu_temp_peak_c: Some(58.4),
            gpu_temp_c: Some(43.2),
            sensors,
            memory: MemorySnapshot {
                ram_used_gb: 9.6,
                ram_total_gb: 16.0,
                ram_pct: 60.0,
                pressure_pct: Some(24),
                wired_gb: 2.8,
                active_gb: 5.3,
                compressed_gb: 1.5,
                free_gb: 6.4,
                swap_used_mb: 128.0,
                swap_total_mb: 2048.0,
                gpu_vram_in_use_gb: Some(1.4),
                gpu_vram_alloc_gb: Some(2.2),
            },
            activity: ActivitySnapshot {
                soc_power_w: 6.8,
                sys_power_w: 11.4,
                cpu_power_w: 3.4,
                gpu_power_w: 1.5,
                ane_power_w: 0.3,
                ram_power_w: 1.2,
                dc_in_power_w: Some(28.4),
                fans: Vec::new(),
                battery_percent: Some(88),
                battery_charging: true,
                battery_plugged: true,
                battery_details: Some(BatteryHealthSnapshot {
                    health_pct: Some(95.2),
                    cycle_count: Some(133),
                    time_to_empty_mins: Some(281),
                    time_to_full_mins: Some(38),
                    adapter_watts: Some(50),
                    net_power_w: Some(18.4),
                    fully_charged: false,
                }),
                disk_read_bps: 24_800_000,
                disk_write_bps: 8_400_000,
                net_in_bps: 14_200_000,
                net_out_bps: 1_850_000,
            },
            top_cpu_processes: vec![
                ProcessSample { pid: 412, name: "ollama".into(), cpu_pct: 64.2, mem_bytes: 2_899_102_924 },
                ProcessSample { pid: 184, name: "WindowServer".into(), cpu_pct: 22.8, mem_bytes: 612_368_384 },
                ProcessSample { pid: 901, name: "rustc".into(), cpu_pct: 18.4, mem_bytes: 964_689_920 },
                ProcessSample { pid: 615, name: "Safari".into(), cpu_pct: 7.3, mem_bytes: 1_181_116_006 },
                ProcessSample { pid: 310, name: "Finder".into(), cpu_pct: 2.1, mem_bytes: 199_229_440 },
            ],
            top_ram_processes: vec![
                ProcessSample { pid: 412, name: "ollama".into(), cpu_pct: 64.2, mem_bytes: 2_899_102_924 },
                ProcessSample { pid: 615, name: "Safari".into(), cpu_pct: 7.3, mem_bytes: 1_181_116_006 },
                ProcessSample { pid: 901, name: "rustc".into(), cpu_pct: 18.4, mem_bytes: 964_689_920 },
                ProcessSample { pid: 184, name: "WindowServer".into(), cpu_pct: 22.8, mem_bytes: 612_368_384 },
                ProcessSample { pid: 720, name: "Docker".into(), cpu_pct: 1.8, mem_bytes: 545_259_520 },
            ],
            processes_warming_up: false,
            forecast: ForecastSnapshot::default(),
            diagnostics: DiagnosticsSnapshot::default(),
            vampire: BatteryVampireSnapshot::default(),
            history: HistorySeries {
                cpu_load,
                p_core_load,
                e_core_load,
                gpu_load,
                cpu_temp_c,
                gpu_temp_c,
                ram_pct,
                memory_pressure,
                soc_power_w,
                disk_read_bps,
                disk_write_bps,
                net_in_bps,
                net_out_bps,
            },
            visibility: RenderVisibility::default(),
            temp_scale: TempScale::Celsius,
            high_contrast_borders: true,
            theme_style: ThemeStyle::Default,
        }
    }

    /// Apple M4 sample snapshot with `show_forecast = true` and a fully matured
    /// 5-minute actual-vs-predicted + 5-minute future forecast dataset.
    pub fn sample_apple_m4_with_forecast() -> Self {
        let mut snap = Self::sample_apple_m4();
        snap.visibility.show_forecast = true;

        let n_past = 30usize;
        let n_fut = 30usize;

        let mut cpu_past_actual = Vec::with_capacity(n_past);
        let mut cpu_past_pred = Vec::with_capacity(n_past);
        let mut temp_past_actual = Vec::with_capacity(n_past);
        let mut temp_past_pred = Vec::with_capacity(n_past);

        let mut cpu_abs_err = 0.0_f32;
        let mut cpu_sq_err = 0.0_f32;
        let mut temp_abs_err = 0.0_f32;
        let mut temp_sq_err = 0.0_f32;

        for i in 0..n_past {
            let t = i as f32 / (n_past as f32 - 1.0);
            // Realistic past 5-minute CPU load curve ending cleanly at 31.8%
            let wave = (t * 6.2).sin() * 6.8 + (t * 11.0 + 0.6).cos() * 3.2;
            let burst = if (12..22).contains(&i) {
                let b = ((i - 12) as f32 / 10.0 * std::f32::consts::PI).sin();
                b * 18.5
            } else {
                0.0
            };
            let raw_cpu = 26.5 + t * 5.3 + wave + burst;
            let actual_cpu = if i == n_past - 1 {
                31.8
            } else {
                raw_cpu.clamp(8.0, 92.0)
            };
            // Earlier 5m-ago forecast: smoother, slightly lagged around the burst (~2.9% MAE)
            let pred_cpu = (actual_cpu - 4.2 * (t * 5.2 + 0.35).sin() + 2.1 * (t * 8.5).cos()
                - burst * 0.32)
                .clamp(8.0, 92.0);
            let e_cpu = (actual_cpu - pred_cpu).abs();
            cpu_abs_err += e_cpu;
            cpu_sq_err += e_cpu * e_cpu;

            cpu_past_actual.push(actual_cpu);
            cpu_past_pred.push(Some(pred_cpu));

            // Realistic past 5-minute CPU temp curve (°C) ending cleanly at 49.2°C
            let raw_temp = 45.2 + t * 4.0 + (t * 4.8).sin() * 2.1 + burst * 0.24;
            let actual_temp = if i == n_past - 1 {
                49.2
            } else {
                raw_temp.clamp(36.0, 82.0)
            };
            let pred_temp = (actual_temp - 1.15 * (t * 4.4 + 0.5).sin() + 0.55 * (t * 7.5).cos()
                - burst * 0.06)
                .clamp(36.0, 82.0);
            let e_temp = (actual_temp - pred_temp).abs();
            temp_abs_err += e_temp;
            temp_sq_err += e_temp * e_temp;

            temp_past_actual.push(actual_temp);
            temp_past_pred.push(Some(pred_temp));
        }

        let cpu_mae = cpu_abs_err / n_past as f32;
        let cpu_rmse = (cpu_sq_err / n_past as f32).sqrt();
        let temp_mae = temp_abs_err / n_past as f32;
        let temp_rmse = (temp_sq_err / n_past as f32).sqrt();

        let mut cpu_fut_pred = Vec::with_capacity(n_fut);
        let mut cpu_fut_low = Vec::with_capacity(n_fut);
        let mut cpu_fut_high = Vec::with_capacity(n_fut);
        let mut temp_fut_pred = Vec::with_capacity(n_fut);
        let mut temp_fut_low = Vec::with_capacity(n_fut);
        let mut temp_fut_high = Vec::with_capacity(n_fut);

        for j in 0..n_fut {
            let h = (j + 1) as f32;
            let frac = h / n_fut as f32;
            // Damped exponential rise toward 38.4% CPU and 53.4°C temp
            let damp = 1.0 - (-2.3 * frac).exp();
            let norm_damp = damp / (1.0 - (-2.3_f32).exp());

            let c_pred = (31.8 + 6.6 * norm_damp).clamp(0.0, 100.0);
            let c_band = 1.6 + 1.35 * h.sqrt();
            cpu_fut_pred.push(c_pred);
            cpu_fut_low.push((c_pred - c_band).clamp(0.0, 100.0));
            cpu_fut_high.push((c_pred + c_band).clamp(0.0, 100.0));

            let t_pred = (49.2 + 4.2 * norm_damp).clamp(20.0, 115.0);
            let t_band = 0.7 + 0.55 * h.sqrt();
            temp_fut_pred.push(t_pred);
            temp_fut_low.push((t_pred - t_band).clamp(20.0, 115.0));
            temp_fut_high.push((t_pred + t_band).clamp(20.0, 115.0));
        }

        snap.forecast = ForecastSnapshot {
            enabled: true,
            elapsed_secs: 600,
            comparison_lag_secs: 300,
            matured_pairs: n_past,
            algorithm_name: "Holt Damped + Thermal".to_string(),
            cpu_load: ForecastMetricSummary {
                current: 31.8,
                predicted_5m: 38.4,
                mae: Some(cpu_mae),
                rmse: Some(cpu_rmse),
                delta_5m: 6.6,
            },
            cpu_temp_c: Some(ForecastMetricSummary {
                current: 49.2,
                predicted_5m: 53.4,
                mae: Some(temp_mae),
                rmse: Some(temp_rmse),
                delta_5m: 4.2,
            }),
            ram_pct: ForecastMetricSummary {
                current: 60.0,
                predicted_5m: 62.4,
                mae: Some(0.9),
                rmse: Some(1.2),
                delta_5m: 2.4,
            },
            soc_power_w: ForecastMetricSummary {
                current: 6.8,
                predicted_5m: 8.1,
                mae: Some(0.6),
                rmse: Some(0.8),
                delta_5m: 1.3,
            },
            cpu_timeline: ForecastTimelineSeries {
                past_actual: cpu_past_actual,
                past_predicted: cpu_past_pred,
                future_predicted: cpu_fut_pred,
                future_low: cpu_fut_low,
                future_high: cpu_fut_high,
            },
            temp_timeline: ForecastTimelineSeries {
                past_actual: temp_past_actual,
                past_predicted: temp_past_pred,
                future_predicted: temp_fut_pred,
                future_low: temp_fut_low,
                future_high: temp_fut_high,
            },
        };

        snap
    }

    /// Reference Apple M4 snapshot with 5-Min Forecast, Silicon Die & Radar, and Battery Vampire enabled.
    pub fn sample_apple_m4_experimental() -> Self {
        let mut snap = Self::sample_apple_m4_with_forecast();
        snap.visibility.show_silicon_die = true;
        snap.visibility.show_battery_vampire = true;
        let spike = AnomalyBadgeSnapshot {
            label: "CPU Spike".to_string(),
            detail: "CPU 78% (rustc)".to_string(),
            severity: 1,
            age_secs: 28,
        };
        snap.diagnostics = DiagnosticsSnapshot {
            enabled: true,
            workload_label: "Balanced".to_string(),
            workload_level: 1,
            thermal_headroom_c: Some(47.0),
            throttle_risk: 0,
            efficiency_score: 91,
            active_anomalies: 1,
            latest_anomaly: Some(spike.clone()),
            anomalies: vec![spike],
        };
        snap.vampire = BatteryVampireSnapshot {
            enabled: true,
            ready: true,
            total_pkg_wakeups_per_sec: 142.0,
            total_intr_wakeups_per_sec: 518.0,
            top_vampires: vec![
                VampireProcessSnapshot {
                    pid: 4120,
                    name: "rustc".to_string(),
                    energy_impact: 64.2,
                    cpu_pct: 58.4,
                    pkg_wakeups_per_sec: 14.0,
                    intr_wakeups_per_sec: 48.0,
                    disk_mb_per_sec: 2.4,
                    est_watts: 4.1,
                    preventing_sleep: false,
                    tag_label: "Heavy Drain".to_string(),
                    severity: 2,
                },
                VampireProcessSnapshot {
                    pid: 2633,
                    name: "Safari".to_string(),
                    energy_impact: 28.6,
                    cpu_pct: 12.2,
                    pkg_wakeups_per_sec: 24.0,
                    intr_wakeups_per_sec: 112.0,
                    disk_mb_per_sec: 0.4,
                    est_watts: 1.8,
                    preventing_sleep: true,
                    tag_label: "Sleep Blocker".to_string(),
                    severity: 2,
                },
                VampireProcessSnapshot {
                    pid: 1844,
                    name: "Chromium Helper".to_string(),
                    energy_impact: 19.4,
                    cpu_pct: 7.5,
                    pkg_wakeups_per_sec: 68.0,
                    intr_wakeups_per_sec: 245.0,
                    disk_mb_per_sec: 0.1,
                    est_watts: 1.2,
                    preventing_sleep: false,
                    tag_label: "Wakeup Storm".to_string(),
                    severity: 1,
                },
                VampireProcessSnapshot {
                    pid: 519,
                    name: "mds_stores".to_string(),
                    energy_impact: 9.8,
                    cpu_pct: 4.1,
                    pkg_wakeups_per_sec: 6.0,
                    intr_wakeups_per_sec: 32.0,
                    disk_mb_per_sec: 18.2,
                    est_watts: 0.6,
                    preventing_sleep: false,
                    tag_label: "Disk Churn".to_string(),
                    severity: 1,
                },
                VampireProcessSnapshot {
                    pid: 413,
                    name: "WindowServer".to_string(),
                    energy_impact: 7.2,
                    cpu_pct: 6.4,
                    pkg_wakeups_per_sec: 11.0,
                    intr_wakeups_per_sec: 38.0,
                    disk_mb_per_sec: 0.0,
                    est_watts: 0.4,
                    preventing_sleep: false,
                    tag_label: "Active".to_string(),
                    severity: 0,
                },
            ],
            sleep_blockers: vec![
                SleepBlockerSnapshot {
                    pid: 2633,
                    name: "Safari".to_string(),
                    scope: "Display".to_string(),
                    reason: "HTMLMediaElement playback".to_string(),
                },
                SleepBlockerSnapshot {
                    pid: 575,
                    name: "coreaudiod".to_string(),
                    scope: "Sleep".to_string(),
                    reason: "audio-out stream".to_string(),
                },
            ],
            last_sleep: Some(SleepDrainSnapshot {
                duration_secs: 6 * 3600 + 42 * 60,
                wake_reason: "Lid Open".to_string(),
                drain_pct: Some(4),
                drain_mah: Some(182),
                drain_pct_per_hr: Some(0.6),
                on_battery: true,
                dark_wakes_delta: Some(3),
                high_sleep_drain: false,
            }),
            sleep_count: Some(21),
            dark_wake_count: Some(14),
            user_wake_count: Some(10),
        };
        snap
    }
}
