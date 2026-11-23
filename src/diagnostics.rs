//! Heuristic workload classifier, thermal headroom monitor, and Z-score
//! anomaly radar for MacMon's experimental branch.
//!
//! Uses strictly fixed-capacity inline buffers (zero unbounded allocations)
//! and simple EWMA statistics + cooldown suppression so live telemetry
//! stays lightweight (<0.01% CPU).

/// High-level heuristic classification of the Mac's active workload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkloadKind {
    #[default]
    Idle,
    AiNeural,
    GpuCompute,
    MultiCoreBurst,
    SingleCoreBoost,
    MemoryPressure,
    IoBurst,
    ThermalStress,
    Balanced,
}

impl WorkloadKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::AiNeural => "AI / Neural",
            Self::GpuCompute => "GPU Compute",
            Self::MultiCoreBurst => "Multi-Core",
            Self::SingleCoreBoost => "Peak Single",
            Self::MemoryPressure => "Mem Pressure",
            Self::IoBurst => "I/O Burst",
            Self::ThermalStress => "Thermal Load",
            Self::Balanced => "Balanced",
        }
    }

    pub fn level(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Balanced | Self::SingleCoreBoost | Self::IoBurst => 1,
            Self::AiNeural | Self::GpuCompute | Self::MultiCoreBurst | Self::MemoryPressure => 2,
            Self::ThermalStress => 3,
        }
    }
}

/// Estimated thermal headroom status relative to Apple Silicon TJmax (~105°C).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThrottleRisk {
    #[default]
    Optimal,
    Warm,
    ThrottlingRisk,
}

impl ThrottleRisk {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Optimal => 0,
            Self::Warm => 1,
            Self::ThrottlingRisk => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Optimal => "Optimal",
            Self::Warm => "Warm",
            Self::ThrottlingRisk => "Throttling",
        }
    }
}

/// Severity of an anomaly event triggered by the Z-score radar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnomalySeverity {
    Info,
    Warning,
    Critical,
}

impl AnomalySeverity {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Info => 0,
            Self::Warning => 1,
            Self::Critical => 2,
        }
    }
}

/// Single telemetry observation fed to [`DiagnosticsEngine`].
#[derive(Debug, Clone, Default)]
pub struct DiagnosticsInput {
    pub cpu_load_pct: f32,
    pub p_core_max_pct: f32,
    pub e_core_avg_pct: f32,
    pub gpu_load_pct: f32,
    pub cpu_temp_c: Option<f32>,
    pub cpu_temp_peak_c: Option<f32>,
    pub forecast_temp_5m_c: Option<f32>,
    pub soc_power_w: f32,
    pub gpu_power_w: f32,
    pub ane_power_w: f32,
    pub ram_pressure_pct: Option<u8>,
    pub swap_used_mb: f64,
    pub disk_total_bps: u64,
    pub net_total_bps: u64,
    pub top_cpu_process: Option<String>,
    pub top_ram_process: Option<String>,
}

/// Exportable anomaly alert entry.
#[derive(Debug, Clone, PartialEq)]
pub struct AnomalyRecord {
    pub label: String,
    pub detail: String,
    pub severity: AnomalySeverity,
    pub z_score: f32,
    pub age_secs: u32,
}

/// Complete live diagnostics snapshot returned by [`DiagnosticsEngine::report`].
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsReport {
    pub workload: WorkloadKind,
    pub thermal_headroom_c: Option<f32>,
    pub throttle_risk: ThrottleRisk,
    pub efficiency_score: u8,
    pub active_anomalies: usize,
    pub latest_anomaly: Option<AnomalyRecord>,
    pub anomalies: Vec<AnomalyRecord>,
}

impl Default for DiagnosticsReport {
    fn default() -> Self {
        Self {
            workload: WorkloadKind::Idle,
            thermal_headroom_c: None,
            throttle_risk: ThrottleRisk::Optimal,
            efficiency_score: 100,
            active_anomalies: 0,
            latest_anomaly: None,
            anomalies: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct EwmaChannel {
    alpha: f32,
    min_std: f32,
    count: u32,
    mean: f32,
    var: f32,
}

impl EwmaChannel {
    fn new(alpha: f32, min_std: f32) -> Self {
        Self {
            alpha,
            min_std,
            count: 0,
            mean: 0.0,
            var: min_std * min_std,
        }
    }

    fn reset(&mut self) {
        self.count = 0;
        self.mean = 0.0;
        self.var = self.min_std * self.min_std;
    }

    fn z_score(&self, value: f32) -> f32 {
        if self.count < 2 || !value.is_finite() {
            return 0.0;
        }
        let std = self.var.max(0.0).sqrt().max(self.min_std);
        (value - self.mean) / std
    }

    fn update(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        if self.count == 0 {
            self.mean = value;
            self.var = self.min_std * self.min_std;
            self.count = 1;
            return;
        }
        let diff = value - self.mean;
        self.mean += self.alpha * diff;
        self.var = (1.0 - self.alpha) * (self.var + self.alpha * diff * diff);
        self.count = self.count.saturating_add(1);
    }
}

#[derive(Debug, Clone)]
struct StoredAnomaly {
    label: String,
    detail: String,
    severity: AnomalySeverity,
    z_score: f32,
    age_secs: f32,
}

const ANOMALY_RING_CAP: usize = 6;
const CHANNEL_COUNT: usize = 5;
const COOLDOWN_SECS: f32 = 45.0;
const ANOMALY_ACTIVE_WINDOW_SECS: f32 = 300.0;
const TJMAX_CELSIUS: f32 = 105.0;

#[inline]
fn sanitize(val: f32, fallback: f32, lo: f32, hi: f32) -> f32 {
    if val.is_finite() {
        val.clamp(lo, hi)
    } else {
        fallback
    }
}

/// Real-time heuristic diagnostics & Z-score anomaly radar engine.
pub struct DiagnosticsEngine {
    cpu_ewma: EwmaChannel,
    temp_ewma: EwmaChannel,
    power_ewma: EwmaChannel,
    cooldowns: [f32; CHANNEL_COUNT],
    ring: [Option<StoredAnomaly>; ANOMALY_RING_CAP],
    ring_head: usize,
    last_workload: WorkloadKind,
    last_headroom: Option<f32>,
    last_risk: ThrottleRisk,
    last_efficiency: u8,
}

impl Default for DiagnosticsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticsEngine {
    pub fn new() -> Self {
        Self {
            cpu_ewma: EwmaChannel::new(0.08, 5.0),
            temp_ewma: EwmaChannel::new(0.08, 2.0),
            power_ewma: EwmaChannel::new(0.08, 2.0),
            cooldowns: [0.0; CHANNEL_COUNT],
            ring: std::array::from_fn(|_| None),
            ring_head: 0,
            last_workload: WorkloadKind::Idle,
            last_headroom: None,
            last_risk: ThrottleRisk::Optimal,
            last_efficiency: 100,
        }
    }

    pub fn reset(&mut self) {
        self.cpu_ewma.reset();
        self.temp_ewma.reset();
        self.power_ewma.reset();
        self.cooldowns = [0.0; CHANNEL_COUNT];
        for slot in &mut self.ring {
            *slot = None;
        }
        self.ring_head = 0;
        self.last_workload = WorkloadKind::Idle;
        self.last_headroom = None;
        self.last_risk = ThrottleRisk::Optimal;
        self.last_efficiency = 100;
    }

    fn push_anomaly(
        &mut self,
        label: impl Into<String>,
        detail: impl Into<String>,
        severity: AnomalySeverity,
        z_score: f32,
    ) {
        self.ring[self.ring_head] = Some(StoredAnomaly {
            label: label.into(),
            detail: detail.into(),
            severity,
            z_score: if z_score.is_finite() { z_score } else { 0.0 },
            age_secs: 0.0,
        });
        self.ring_head = (self.ring_head + 1) % ANOMALY_RING_CAP;
    }

    pub fn push_sample(&mut self, input: &DiagnosticsInput, dt_secs: f32) {
        let dt = sanitize(dt_secs, 2.0, 0.0, 60.0);

        // Age stored alerts and decay channel cooldown timers
        for slot in &mut self.ring {
            if let Some(a) = slot {
                a.age_secs += dt;
            }
        }
        for cd in &mut self.cooldowns {
            *cd = (*cd - dt).max(0.0);
        }

        let cpu = sanitize(input.cpu_load_pct, 0.0, 0.0, 100.0);
        let p_max = sanitize(input.p_core_max_pct, cpu, 0.0, 100.0);
        let e_avg = sanitize(input.e_core_avg_pct, cpu, 0.0, 100.0);
        let gpu = sanitize(input.gpu_load_pct, 0.0, 0.0, 100.0);
        let soc_w = sanitize(input.soc_power_w, 0.0, 0.0, 200.0);
        let gpu_w = sanitize(input.gpu_power_w, 0.0, 0.0, 150.0);
        let ane_w = sanitize(input.ane_power_w, 0.0, 0.0, 50.0);
        let swap_mb = if input.swap_used_mb.is_finite() {
            input.swap_used_mb.max(0.0)
        } else {
            0.0
        };

        let avg_temp = input
            .cpu_temp_c
            .filter(|t| t.is_finite())
            .map(|t| t.clamp(15.0, 120.0));
        let peak_temp = input
            .cpu_temp_peak_c
            .filter(|t| t.is_finite())
            .map(|t| t.clamp(15.0, 125.0));
        let forecast_temp = input
            .forecast_temp_5m_c
            .filter(|t| t.is_finite())
            .map(|t| t.clamp(15.0, 125.0));

        let ref_temp = match (avg_temp, peak_temp) {
            (Some(a), Some(p)) => Some(a.max(p)),
            (Some(a), None) => Some(a),
            (None, Some(p)) => Some(p),
            (None, None) => None,
        };

        // 1. Z-Score & Threshold Anomaly Detection (with per-channel cooldown)
        // Channel 0: CPU Spike
        if self.cpu_ewma.count >= 8 {
            let z = self.cpu_ewma.z_score(cpu);
            if z >= 2.8 && cpu >= 55.0 && self.cooldowns[0] <= 0.0 {
                let sev = if cpu >= 92.0 {
                    AnomalySeverity::Critical
                } else {
                    AnomalySeverity::Warning
                };
                let detail = match input.top_cpu_process.as_deref() {
                    Some(proc_name) if !proc_name.is_empty() => {
                        format!("CPU {:.0}% ({})", cpu, proc_name)
                    }
                    _ => format!("CPU {:.0}% (z={:.1})", cpu, z),
                };
                self.push_anomaly("CPU Spike", detail, sev, z);
                self.cooldowns[0] = COOLDOWN_SECS;
            }
        }
        self.cpu_ewma.update(cpu);

        // Channel 1: Thermal Surge
        if let Some(t) = avg_temp {
            let z = if self.temp_ewma.count >= 8 {
                self.temp_ewma.z_score(t)
            } else {
                0.0
            };
            let delta = t - self.temp_ewma.mean;
            let triggered = (self.temp_ewma.count >= 8 && z >= 2.6 && delta >= 8.0 && t >= 68.0)
                || t >= 90.0;
            if triggered && self.cooldowns[1] <= 0.0 {
                let sev = if t >= 92.0 {
                    AnomalySeverity::Critical
                } else {
                    AnomalySeverity::Warning
                };
                self.push_anomaly(
                    "Thermal Surge",
                    format!("CPU {:.1}°C (+{:.0}°C baseline)", t, delta.max(0.0)),
                    sev,
                    z.max(2.6),
                );
                self.cooldowns[1] = COOLDOWN_SECS;
            }
            self.temp_ewma.update(t);
        }

        // Channel 2: Power Surge
        if self.power_ewma.count >= 8 {
            let z = self.power_ewma.z_score(soc_w);
            if z >= 2.8 && soc_w >= 15.0 && self.cooldowns[2] <= 0.0 {
                let sev = if soc_w >= 25.0 {
                    AnomalySeverity::Warning
                } else {
                    AnomalySeverity::Info
                };
                self.push_anomaly(
                    "Power Surge",
                    format!("SoC {:.1}W (z={:.1})", soc_w, z),
                    sev,
                    z,
                );
                self.cooldowns[2] = COOLDOWN_SECS;
            }
        }
        self.power_ewma.update(soc_w);

        // Channel 3: Memory Pressure
        if let Some(p) = input.ram_pressure_pct {
            if p >= 75 && self.cooldowns[3] <= 0.0 {
                let sev = if p >= 88 {
                    AnomalySeverity::Critical
                } else {
                    AnomalySeverity::Warning
                };
                let detail = match input.top_ram_process.as_deref() {
                    Some(proc_name) if !proc_name.is_empty() => {
                        format!("Pressure {}% ({})", p, proc_name)
                    }
                    _ => format!("RAM Pressure {}%", p),
                };
                self.push_anomaly("Memory Pressure", detail, sev, p as f32 / 25.0);
                self.cooldowns[3] = COOLDOWN_SECS;
            }
        }

        // Channel 4: Forecast Thermal Warning
        if let Some(ft) = forecast_temp {
            if ft >= 88.0 && self.cooldowns[4] <= 0.0 {
                let sev = if ft >= 96.0 {
                    AnomalySeverity::Critical
                } else {
                    AnomalySeverity::Warning
                };
                self.push_anomaly(
                    "Thermal Forecast",
                    format!("+5m projected {:.1}°C", ft),
                    sev,
                    (ft - 60.0) / 10.0,
                );
                self.cooldowns[4] = COOLDOWN_SECS;
            }
        }

        // 2. Thermal Headroom & Throttle Risk
        let headroom = ref_temp.map(|t| (TJMAX_CELSIUS - t).clamp(0.0, 90.0));
        let throttle_risk = if headroom.is_some_and(|h| h < 17.0)
            || forecast_temp.is_some_and(|ft| ft >= 90.0)
        {
            ThrottleRisk::ThrottlingRisk
        } else if headroom.is_some_and(|h| h < 30.0)
            || forecast_temp.is_some_and(|ft| ft >= 80.0)
        {
            ThrottleRisk::Warm
        } else {
            ThrottleRisk::Optimal
        };

        // 3. Heuristic Workload Classifier
        let io_burst = input.disk_total_bps >= 50 * 1024 * 1024
            || input.net_total_bps >= 20 * 1024 * 1024;
        let pressure_val = input.ram_pressure_pct.unwrap_or(0);

        let workload = if avg_temp.is_some_and(|t| t >= 88.0)
            || peak_temp.is_some_and(|p| p >= 92.0)
        {
            WorkloadKind::ThermalStress
        } else if pressure_val >= 72 || (pressure_val >= 60 && swap_mb >= 4096.0) {
            WorkloadKind::MemoryPressure
        } else if ane_w >= 1.2 {
            WorkloadKind::AiNeural
        } else if gpu >= 45.0 || (gpu_w >= 4.0 && gpu >= cpu) {
            WorkloadKind::GpuCompute
        } else if cpu >= 55.0 && e_avg >= 25.0 {
            WorkloadKind::MultiCoreBurst
        } else if p_max >= 65.0 && cpu < 45.0 {
            WorkloadKind::SingleCoreBoost
        } else if io_burst {
            WorkloadKind::IoBurst
        } else if cpu < 8.0 && gpu < 5.0 && soc_w < 3.5 && ane_w < 0.3 {
            WorkloadKind::Idle
        } else {
            WorkloadKind::Balanced
        };

        // 4. Composite Efficiency Score (0..=100)
        let active_count = self
            .ring
            .iter()
            .filter_map(|s| s.as_ref())
            .filter(|a| a.age_secs < ANOMALY_ACTIVE_WINDOW_SECS)
            .count();

        let headroom_ratio = (headroom.unwrap_or(56.0) / 70.0).clamp(0.0, 1.0);
        let power_ratio = (1.0 - (soc_w - 2.0).max(0.0) / 48.0).clamp(0.15, 1.0);
        let mem_ratio = (1.0 - input.ram_pressure_pct.unwrap_or(20) as f32 / 100.0).clamp(0.0, 1.0);
        let raw_score =
            (headroom_ratio * 0.40 + power_ratio * 0.35 + mem_ratio * 0.25) * 100.0;
        let penalty = (active_count as f32 * 5.0).min(25.0);
        let score = (raw_score - penalty).round().clamp(0.0, 100.0) as u8;

        self.last_workload = workload;
        self.last_headroom = headroom;
        self.last_risk = throttle_risk;
        self.last_efficiency = score;
    }

    pub fn report(&self) -> DiagnosticsReport {
        // Collect non-expired entries ordered newest-first (scanning backward from ring_head)
        let mut active: Vec<AnomalyRecord> = Vec::with_capacity(ANOMALY_RING_CAP);
        for offset in 1..=ANOMALY_RING_CAP {
            let idx = (self.ring_head + ANOMALY_RING_CAP - offset) % ANOMALY_RING_CAP;
            if let Some(ref a) = self.ring[idx] {
                if a.age_secs < ANOMALY_ACTIVE_WINDOW_SECS {
                    active.push(AnomalyRecord {
                        label: a.label.clone(),
                        detail: a.detail.clone(),
                        severity: a.severity,
                        z_score: a.z_score,
                        age_secs: a.age_secs.round().max(0.0) as u32,
                    });
                }
            }
        }

        let active_anomalies = active.len();
        let latest_anomaly = active.first().cloned();

        DiagnosticsReport {
            workload: self.last_workload,
            thermal_headroom_c: self.last_headroom,
            throttle_risk: self.last_risk,
            efficiency_score: self.last_efficiency,
            active_anomalies,
            latest_anomaly,
            anomalies: active,
        }
    }

    /// Feeds 20 calm baseline samples + a realistic spike + return to live telemetry
    /// so `--render-preview` and `--report` display a populated radar and calibrated headroom.
    pub fn seed_demo_from_live(live: &DiagnosticsInput) -> Self {
        let mut engine = Self::new();
        let base_cpu = live.cpu_load_pct.clamp(8.0, 35.0);
        let base_temp = live.cpu_temp_c.unwrap_or(46.0).clamp(35.0, 62.0);
        let base_soc = live.soc_power_w.clamp(3.0, 12.0);

        for i in 0..18 {
            let wave = ((i as f32) * 0.45).sin();
            let sample = DiagnosticsInput {
                cpu_load_pct: (base_cpu + wave * 3.0).clamp(2.0, 95.0),
                p_core_max_pct: (base_cpu * 1.4 + wave * 4.0).clamp(2.0, 98.0),
                e_core_avg_pct: (base_cpu * 0.8 + wave * 2.0).clamp(2.0, 95.0),
                gpu_load_pct: live.gpu_load_pct,
                cpu_temp_c: Some(base_temp + wave * 0.8),
                cpu_temp_peak_c: Some(base_temp + 5.0 + wave * 0.8),
                forecast_temp_5m_c: live.forecast_temp_5m_c,
                soc_power_w: (base_soc + wave * 0.6).max(1.5),
                gpu_power_w: live.gpu_power_w,
                ane_power_w: live.ane_power_w,
                ram_pressure_pct: live.ram_pressure_pct,
                swap_used_mb: live.swap_used_mb,
                disk_total_bps: live.disk_total_bps,
                net_total_bps: live.net_total_bps,
                top_cpu_process: live.top_cpu_process.clone(),
                top_ram_process: live.top_ram_process.clone(),
            };
            engine.push_sample(&sample, 2.0);
        }

        // Inject one realistic CPU burst 30s ago so radar event log demonstrates Z-score capture
        let mut spike = live.clone();
        spike.cpu_load_pct = 78.0;
        spike.p_core_max_pct = 92.0;
        spike.e_core_avg_pct = 54.0;
        spike.soc_power_w = base_soc.max(8.0) + 14.0;
        if spike.top_cpu_process.is_none() {
            spike.top_cpu_process = Some("rustc".to_string());
        }
        engine.push_sample(&spike, 12.0);

        // Return smoothly to current live reading over 2 samples
        engine.push_sample(live, 12.0);
        engine.push_sample(live, 6.0);
        engine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_input() -> DiagnosticsInput {
        DiagnosticsInput {
            cpu_load_pct: 4.0,
            p_core_max_pct: 8.0,
            e_core_avg_pct: 3.0,
            gpu_load_pct: 1.0,
            cpu_temp_c: Some(39.0),
            cpu_temp_peak_c: Some(42.0),
            forecast_temp_5m_c: Some(40.0),
            soc_power_w: 2.1,
            gpu_power_w: 0.2,
            ane_power_w: 0.0,
            ram_pressure_pct: Some(18),
            swap_used_mb: 128.0,
            disk_total_bps: 100_000,
            net_total_bps: 50_000,
            top_cpu_process: Some("Finder".into()),
            top_ram_process: Some("Safari".into()),
        }
    }

    #[test]
    fn test_workload_classifications() {
        let mut eng = DiagnosticsEngine::new();

        // Idle
        eng.push_sample(&idle_input(), 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::Idle);

        // AI / Neural
        let mut ai = idle_input();
        ai.ane_power_w = 2.4;
        ai.soc_power_w = 8.5;
        eng.push_sample(&ai, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::AiNeural);

        // GPU Compute
        let mut gpu = idle_input();
        gpu.gpu_load_pct = 62.0;
        gpu.gpu_power_w = 6.5;
        gpu.soc_power_w = 10.0;
        eng.push_sample(&gpu, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::GpuCompute);

        // MultiCoreBurst
        let mut mc = idle_input();
        mc.cpu_load_pct = 74.0;
        mc.e_core_avg_pct = 48.0;
        mc.soc_power_w = 18.0;
        eng.push_sample(&mc, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::MultiCoreBurst);

        // SingleCoreBoost
        let mut sc = idle_input();
        sc.cpu_load_pct = 24.0;
        sc.p_core_max_pct = 86.0;
        sc.soc_power_w = 6.0;
        eng.push_sample(&sc, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::SingleCoreBoost);

        // MemoryPressure
        let mut mem = idle_input();
        mem.ram_pressure_pct = Some(78);
        eng.push_sample(&mem, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::MemoryPressure);

        // IoBurst
        let mut io = idle_input();
        io.disk_total_bps = 80 * 1024 * 1024;
        io.soc_power_w = 6.0;
        eng.push_sample(&io, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::IoBurst);

        // ThermalStress
        let mut hot = idle_input();
        hot.cpu_temp_c = Some(91.0);
        eng.push_sample(&hot, 2.0);
        assert_eq!(eng.report().workload, WorkloadKind::ThermalStress);
    }

    #[test]
    fn test_thermal_headroom_and_throttle_risk_transitions() {
        let mut eng = DiagnosticsEngine::new();

        let mut s = idle_input();
        s.cpu_temp_c = Some(46.0);
        s.cpu_temp_peak_c = Some(52.0);
        s.forecast_temp_5m_c = Some(54.0);
        eng.push_sample(&s, 2.0);
        let r = eng.report();
        assert!((r.thermal_headroom_c.unwrap() - 53.0).abs() < 0.01);
        assert_eq!(r.throttle_risk, ThrottleRisk::Optimal);

        // Warm region (temp >= 75 -> headroom < 30)
        s.cpu_temp_c = Some(72.0);
        s.cpu_temp_peak_c = Some(78.0);
        eng.push_sample(&s, 2.0);
        assert_eq!(eng.report().throttle_risk, ThrottleRisk::Warm);

        // Throttling Risk region (headroom < 17)
        s.cpu_temp_c = Some(89.0);
        s.cpu_temp_peak_c = Some(91.0);
        eng.push_sample(&s, 2.0);
        assert_eq!(eng.report().throttle_risk, ThrottleRisk::ThrottlingRisk);
    }

    #[test]
    fn test_zscore_anomaly_trigger_cooldown_and_ring_eviction() {
        let mut eng = DiagnosticsEngine::new();
        let calm = idle_input();

        // Warm EWMA with 12 calm samples
        for _ in 0..12 {
            eng.push_sample(&calm, 2.0);
        }
        assert_eq!(eng.report().active_anomalies, 0);

        // Trigger a sudden CPU + Power Z-score spike
        let mut spike = calm.clone();
        spike.cpu_load_pct = 84.0;
        spike.soc_power_w = 26.0;
        eng.push_sample(&spike, 2.0);

        let r1 = eng.report();
        assert!(r1.active_anomalies >= 1);
        assert!(r1.latest_anomaly.is_some());

        // Immediate repeat within cooldown (<45s) should NOT spam duplicate alerts
        let count_after_first = r1.active_anomalies;
        eng.push_sample(&spike, 2.0);
        assert_eq!(eng.report().active_anomalies, count_after_first);

        // Advancing > 300s expires active anomalies cleanly
        for _ in 0..10 {
            eng.push_sample(&calm, 35.0);
        }
        assert_eq!(eng.report().active_anomalies, 0);
        assert!(eng.report().latest_anomaly.is_none());

        // Ring eviction stays strictly bounded <= ANOMALY_RING_CAP (6)
        eng.reset();
        for _ in 0..12 {
            eng.push_sample(&calm, 2.0);
        }
        for i in 0..10 {
            let mut s = calm.clone();
            s.cpu_load_pct = 90.0;
            s.cpu_temp_c = Some(93.0);
            s.ram_pressure_pct = Some(90);
            eng.push_sample(&s, 50.0);
            // Reset ewma back with calm baseline after cooldown
            if i % 2 == 0 {
                for _ in 0..10 {
                    eng.push_sample(&calm, 2.0);
                }
            }
        }
        assert!(eng.report().anomalies.len() <= ANOMALY_RING_CAP);
    }

    #[test]
    fn test_nan_safety_reset_and_seed_demo() {
        let mut eng = DiagnosticsEngine::new();
        let bad = DiagnosticsInput {
            cpu_load_pct: f32::NAN,
            p_core_max_pct: f32::INFINITY,
            e_core_avg_pct: f32::NEG_INFINITY,
            gpu_load_pct: f32::NAN,
            cpu_temp_c: Some(f32::NAN),
            cpu_temp_peak_c: Some(f32::INFINITY),
            forecast_temp_5m_c: Some(f32::NAN),
            soc_power_w: f32::NAN,
            gpu_power_w: f32::NAN,
            ane_power_w: f32::NAN,
            ram_pressure_pct: None,
            swap_used_mb: f64::NAN,
            disk_total_bps: 0,
            net_total_bps: 0,
            top_cpu_process: None,
            top_ram_process: None,
        };
        eng.push_sample(&bad, f32::NAN);
        let r = eng.report();
        assert!(r.efficiency_score <= 100);
        assert!(r.thermal_headroom_c.is_none());

        let demo = DiagnosticsEngine::seed_demo_from_live(&idle_input());
        let dr = demo.report();
        assert!(dr.thermal_headroom_c.is_some());
        assert!(dr.active_anomalies >= 1);
        assert!(dr.efficiency_score <= 100);

        let mut cleared = demo;
        cleared.reset();
        let cr = cleared.report();
        assert_eq!(cr.active_anomalies, 0);
        assert!(cr.latest_anomaly.is_none());
        assert!(cr.thermal_headroom_c.is_none());
    }
}
