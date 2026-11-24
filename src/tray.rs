#![allow(unexpected_cfgs)]

use crate::config::{AppConfig, DisplayStyle, TempUnit};
use crate::diagnostics::{DiagnosticsEngine, DiagnosticsInput};
use crate::forecast::{
    ForecastEngine, ForecastMetricReport, ForecastSampleInput, ForecastTimelineReport,
};
use crate::graphics::{
    self, ActivitySnapshot, AnomalyBadgeSnapshot, BatteryHealthSnapshot, BatteryVampireSnapshot,
    CardKind, CoreSample, DashboardSnapshot, DiagnosticsSnapshot, FanSample, FloatingHud,
    ForecastMetricSummary, ForecastSnapshot, ForecastTimelineSeries, MemorySnapshot, ProcessSample,
    RenderVisibility, SensorSample, SleepBlockerSnapshot, SleepDrainSnapshot, TempScale,
    VampireProcessSnapshot, FONT_WEIGHT_REGULAR, ns_font, ns_string_auto, with_autorelease_pool,
};
use crate::history::MetricsHistory;
use crate::metrics::{FanInfo, SystemMetrics, TierInfo};
use crate::processes::{format_mem_compact, ProcessSampler, TopProcesses};
use crate::report;
use crate::vampire::{VampireReport, VampireSampler};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

pub type Id = crate::graphics::Id;
pub const NIL: Id = crate::graphics::NIL;

// AppKit NSCellImagePosition constants
const NS_NO_IMAGE: isize = 0;
const NS_IMAGE_ONLY: isize = 1;
const NS_IMAGE_LEFT: isize = 2;

// Dispatch main queue
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *mut c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

pub fn get_main_queue() -> *mut c_void {
    unsafe { &_dispatch_main_q as *const c_void as *mut c_void }
}

pub fn dispatch_to_main<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let raw = Box::into_raw(boxed) as *mut c_void;
    unsafe {
        dispatch_async_f(get_main_queue(), raw, run_dispatch_box);
    }
}

extern "C" fn run_dispatch_box(ctx: *mut c_void) {
    // Wrap every main-queue callback in an autorelease pool so zero ObjC temporaries leak.
    with_autorelease_pool(|| {
        let boxed = unsafe { Box::from_raw(ctx as *mut Box<dyn FnOnce() + Send>) };
        boxed();
    });
}

// ============================================================================
// Backward-Compatible Formatting Helpers (preserved for v0.1.0 tests & utilities)
// ============================================================================

/// Renders a subtle, clean Unicode visual mini-meter/bar (e.g. `[■■■■□□□□]`).
#[allow(dead_code)]
pub fn render_bar(pct: f32, width: usize) -> String {
    let clamped = pct.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * (width as f32)).round() as usize;
    let filled = filled.min(width);
    let empty = width.saturating_sub(filled);
    let mut bar = String::with_capacity(width * 3 + 2);
    bar.push('[');
    for _ in 0..filled {
        bar.push('■');
    }
    for _ in 0..empty {
        bar.push('□');
    }
    bar.push(']');
    bar
}

#[allow(dead_code)]
pub fn format_header(chip: Option<&str>, model: Option<&str>) -> String {
    match (chip, model) {
        (Some(c), Some(model)) => format!(" {} ({})", c, model),
        (Some(c), None) => format!(" {}", c),
        (None, Some(model)) => format!(" Mac ({})", model),
        (None, None) => " Mac System Monitor".to_string(),
    }
}

#[allow(dead_code)]
pub fn format_cpu_temp(temp: Option<f32>) -> String {
    match temp {
        Some(c) => format!("  CPU Temp:        {:.1} °C", c),
        None => "  CPU Temp:        --".to_string(),
    }
}

#[allow(dead_code)]
pub fn format_gpu_temp(temp: Option<f32>) -> String {
    match temp {
        Some(g) => format!("  GPU Temp:        {:.1} °C", g),
        None => "  GPU Temp:        N/A".to_string(),
    }
}

#[allow(dead_code)]
pub fn format_cpu_load(load_pct: f32) -> String {
    let bar = render_bar(load_pct, 8);
    format!("  Total Load:      {} {:.1}%", bar, load_pct)
}

#[allow(dead_code)]
pub fn format_cpu_tiers(tiers: &[TierInfo]) -> String {
    if !tiers.is_empty() {
        let mut parts = Vec::new();
        for t in tiers {
            let freq_ghz = t.freq_mhz as f64 / 1000.0;
            parts.push(format!(
                "{}-Cores: {:.1}% @ {:.2} GHz",
                t.label, t.load_pct, freq_ghz
            ));
        }
        format!("  {}", parts.join("  |  "))
    } else {
        "  Cores:           Active".to_string()
    }
}

#[allow(dead_code)]
pub fn format_power(m: &SystemMetrics) -> String {
    format!(
        "  Power:           CPU {:.2} W | GPU {:.2} W | ANE {:.2} W | SoC {:.2} W",
        m.cpu_power_w, m.gpu_power_w, m.ane_power_w, m.soc_power_w
    )
}

#[allow(dead_code)]
pub fn format_ram(m: &SystemMetrics) -> String {
    let ram_pct = m.ram_pct() as f32;
    let bar = render_bar(ram_pct, 8);
    format!(
        "  RAM Usage:       {} {:.2} GB / {:.2} GB ({:.1}%)",
        bar,
        m.ram_used_gb(),
        m.ram_total_gb(),
        ram_pct
    )
}

#[allow(dead_code)]
pub fn format_vm_stats(m: &SystemMetrics) -> String {
    if let Some(vm) = m.vm_details {
        format!(
            "  Mach VM:         Wired {:.2}G | Active {:.2}G | Comp {:.2}G | Free {:.2}G",
            vm.wired_gb(),
            vm.active_gb(),
            vm.compressed_gb(),
            vm.free_gb()
        )
    } else {
        "  Mach VM:         Active".to_string()
    }
}

#[allow(dead_code)]
pub fn format_pressure(m: &SystemMetrics) -> String {
    match m.memory_pressure_pct {
        Some(p) => {
            let p_bar = render_bar(p as f32, 8);
            let level = if p < 40 {
                "Normal"
            } else if p < 70 {
                "Warning"
            } else {
                "Critical"
            };
            format!("  Pressure:        {} {}% ({})", p_bar, p, level)
        }
        None => "  Pressure:        Normal".to_string(),
    }
}

#[allow(dead_code)]
pub fn format_swap(m: &SystemMetrics) -> String {
    format!(
        "  Swap Usage:      {:.0} MB / {:.0} MB ({:.0}%)",
        m.swap_used_mb(),
        m.swap_total_mb(),
        m.swap_pct()
    )
}

#[allow(dead_code)]
pub fn format_fans(fans: &[FanInfo]) -> String {
    if fans.is_empty() {
        "  Fans:            Fanless / Silent (0 RPM)".to_string()
    } else {
        let parts: Vec<String> = fans
            .iter()
            .map(|f| {
                if let Some(max) = f.max_rpm {
                    format!("{}: {} RPM (max {})", f.name, f.rpm, max)
                } else {
                    format!("{}: {} RPM", f.name, f.rpm)
                }
            })
            .collect();
        format!("  Fans:            {}", parts.join(" | "))
    }
}

#[allow(dead_code)]
pub fn format_battery(m: &SystemMetrics) -> String {
    if let Some(pct) = m.battery_percent {
        let state = if m.is_charging() {
            "Charging"
        } else if m.is_plugged() {
            "Plugged"
        } else {
            "On Battery"
        };
        let dc_str = match m.dc_in_power_w {
            Some(dc) if dc > 0.0 => format!(" • {:.1} W", dc),
            _ => String::new(),
        };
        format!("  Battery:         {}% ({}{})", pct, state, dc_str)
    } else if m.is_plugged() {
        "  Power Source:    AC Power".to_string()
    } else {
        "  Power Source:    AC Power (Desktop)".to_string()
    }
}

#[allow(dead_code)]
pub fn format_disk(m: &SystemMetrics) -> String {
    format!(
        "  Disk I/O:        R: {} | W: {}",
        SystemMetrics::format_rate(m.disk_read_rate()),
        SystemMetrics::format_rate(m.disk_write_rate())
    )
}

#[allow(dead_code)]
pub fn format_network(m: &SystemMetrics) -> String {
    format!(
        "  Network:         ↓ {} | ↑ {}",
        SystemMetrics::format_rate(m.net_in_rate()),
        SystemMetrics::format_rate(m.net_out_rate())
    )
}

// ============================================================================
// DashboardSnapshot Adapter & Clipboard Formatter
// ============================================================================

pub fn render_visibility_from_config(config: &AppConfig) -> RenderVisibility {
    RenderVisibility {
        show_charts: config.sections.show_charts,
        show_per_core: config.sections.show_per_core,
        show_thermals: config.sections.show_thermals,
        show_memory: config.sections.show_memory,
        show_activity: config.sections.show_activity,
        show_processes: config.sections.show_processes,
        show_forecast: config.forecast_enabled,
        show_silicon_die: config.silicon_die_enabled,
        show_battery_vampire: config.battery_vampire_enabled,
    }
}

pub fn temp_scale_from_unit(unit: TempUnit) -> TempScale {
    match unit {
        TempUnit::Celsius => TempScale::Celsius,
        TempUnit::Fahrenheit => TempScale::Fahrenheit,
    }
}

pub fn theme_style_from_config(style: crate::config::ThemeStyle) -> graphics::ThemeStyle {
    match style {
        crate::config::ThemeStyle::Default => graphics::ThemeStyle::Default,
        crate::config::ThemeStyle::Grayscale => graphics::ThemeStyle::Grayscale,
    }
}

/// Converts live `(&SystemMetrics, &MetricsHistory, &AppConfig)` into an existing
/// `DashboardSnapshot` in-place, reusing `HistorySeries` vector capacities.
pub fn sync_dashboard_snapshot(
    dst: &mut DashboardSnapshot,
    m: &SystemMetrics,
    history: &MetricsHistory,
    config: &AppConfig,
) {
    dst.app_version.clear();
    dst.app_version.push_str(env!("CARGO_PKG_VERSION"));

    dst.chip_name = m
        .chip_name
        .clone()
        .unwrap_or_else(|| "Apple Silicon".to_string());
    dst.mac_model = m.mac_model.clone();
    dst.uptime_secs = m.uptime_secs;

    dst.cpu_load_pct = m.cpu_load_pct;
    dst.gpu_load_pct = m.gpu_load_pct;
    dst.gpu_freq_mhz = m.gpu_freq_mhz;

    dst.cores.clear();
    for c in m.all_cores() {
        dst.cores.push(CoreSample {
            label: c.label.clone(),
            tier: c.tier.clone(),
            load_pct: c.load_pct,
            freq_mhz: c.freq_mhz,
        });
    }

    dst.cpu_temp_c = m.cpu_temp;
    dst.cpu_temp_peak_c = m.cpu_temp_max;
    dst.gpu_temp_c = m.gpu_temp;

    dst.sensors.clear();
    for s in &m.thermal_sensors {
        dst.sensors.push(SensorSample {
            name: s.name.clone(),
            temp_c: s.temp_c,
        });
    }

    const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;
    dst.memory = MemorySnapshot {
        ram_used_gb: m.ram_used_gb(),
        ram_total_gb: m.ram_total_gb(),
        ram_pct: m.ram_pct() as f32,
        pressure_pct: m.memory_pressure_pct,
        wired_gb: m.wired_gb().unwrap_or(0.0),
        active_gb: m.active_gb().unwrap_or(0.0),
        compressed_gb: m.compressed_gb().unwrap_or(0.0),
        free_gb: m.free_gb().unwrap_or(0.0),
        swap_used_mb: m.swap_used_mb(),
        swap_total_mb: m.swap_total_mb(),
        gpu_vram_in_use_gb: m.gpu_mem_in_use_bytes.map(|b| b as f64 / BYTES_PER_GB),
        gpu_vram_alloc_gb: m.gpu_mem_alloc_bytes.map(|b| b as f64 / BYTES_PER_GB),
    };

    dst.activity = ActivitySnapshot {
        soc_power_w: m.soc_power_w,
        sys_power_w: m.sys_power_w,
        cpu_power_w: m.cpu_power_w,
        gpu_power_w: m.gpu_power_w,
        ane_power_w: m.ane_power_w,
        ram_power_w: m.ram_power_w,
        dc_in_power_w: m.dc_in_power_w,
        fans: m
            .fans
            .iter()
            .map(|f| FanSample {
                name: f.name.clone(),
                rpm: f.rpm,
                max_rpm: f.max_rpm,
            })
            .collect(),
        battery_percent: m.battery_percent,
        battery_charging: m.is_charging(),
        battery_plugged: m.is_plugged(),
        battery_details: m.battery_details.map(|bd| BatteryHealthSnapshot {
            health_pct: bd.health_pct,
            cycle_count: bd.cycle_count,
            time_to_empty_mins: bd.time_to_empty_mins,
            time_to_full_mins: bd.time_to_full_mins,
            adapter_watts: bd.adapter_watts,
            net_power_w: bd.net_power_w,
            fully_charged: bd.fully_charged,
        }),
        disk_read_bps: m.disk_read_rate(),
        disk_write_bps: m.disk_write_rate(),
        net_in_bps: m.net_in_rate(),
        net_out_bps: m.net_out_rate(),
    };

    history.cpu_load.copy_ordered_into(&mut dst.history.cpu_load);
    history
        .p_core_load
        .copy_ordered_into(&mut dst.history.p_core_load);
    history
        .e_core_load
        .copy_ordered_into(&mut dst.history.e_core_load);
    history.gpu_load.copy_ordered_into(&mut dst.history.gpu_load);
    history
        .cpu_temp
        .copy_ordered_into(&mut dst.history.cpu_temp_c);
    history
        .gpu_temp
        .copy_ordered_into(&mut dst.history.gpu_temp_c);
    history.ram_pct.copy_ordered_into(&mut dst.history.ram_pct);
    history
        .memory_pressure
        .copy_ordered_into(&mut dst.history.memory_pressure);
    history
        .soc_power_w
        .copy_ordered_into(&mut dst.history.soc_power_w);
    history
        .disk_read_bps
        .copy_ordered_into(&mut dst.history.disk_read_bps);
    history
        .disk_write_bps
        .copy_ordered_into(&mut dst.history.disk_write_bps);
    history
        .net_in_bps
        .copy_ordered_into(&mut dst.history.net_in_bps);
    history
        .net_out_bps
        .copy_ordered_into(&mut dst.history.net_out_bps);

    dst.visibility = render_visibility_from_config(config);
    dst.temp_scale = temp_scale_from_unit(config.temp_unit);
    dst.high_contrast_borders = config.high_contrast_borders;
    dst.theme_style = theme_style_from_config(config.theme_style);
}

/// Synchronizes lazy top-process lists into `DashboardSnapshot` in-place.
pub fn sync_dashboard_processes(
    dst: &mut DashboardSnapshot,
    procs: &TopProcesses,
    warming_up: bool,
) {
    dst.top_cpu_processes.clear();
    for p in &procs.top_cpu {
        dst.top_cpu_processes.push(ProcessSample {
            pid: p.pid,
            name: p.name.clone(),
            cpu_pct: p.cpu_pct,
            mem_bytes: p.mem_bytes,
        });
    }
    dst.top_ram_processes.clear();
    for p in &procs.top_ram {
        dst.top_ram_processes.push(ProcessSample {
            pid: p.pid,
            name: p.name.clone(),
            cpu_pct: p.cpu_pct,
            mem_bytes: p.mem_bytes,
        });
    }
    dst.processes_warming_up = warming_up;
}

/// Extracts the minimal telemetry sample needed by the 5-minute heuristic forecast engine.
pub fn forecast_input_from_metrics(m: &SystemMetrics) -> ForecastSampleInput {
    ForecastSampleInput {
        cpu_load_pct: m.cpu_load_pct,
        cpu_temp_c: m.cpu_temp,
        ram_pct: m.ram_pct() as f32,
        soc_power_w: m.soc_power_w,
    }
}

/// Synchronizes the 5-minute forecast engine output into `DashboardSnapshot` in-place.
///
/// When `enabled` is `false`, resets `dst.forecast` to default without computing `engine.report()`.
pub fn sync_dashboard_forecast(
    dst: &mut DashboardSnapshot,
    engine: &ForecastEngine,
    enabled: bool,
) {
    if !enabled {
        dst.forecast = ForecastSnapshot::default();
        return;
    }

    let report = engine.report();
    let map_metric = |m: ForecastMetricReport| ForecastMetricSummary {
        current: m.current,
        predicted_5m: m.predicted_5m,
        mae: m.mae,
        rmse: m.rmse,
        delta_5m: m.delta_5m,
    };
    let map_timeline = |t: ForecastTimelineReport| ForecastTimelineSeries {
        past_actual: t.past_actual,
        past_predicted: t.past_predicted,
        future_predicted: t.future_predicted,
        future_low: t.future_low,
        future_high: t.future_high,
    };

    dst.forecast = ForecastSnapshot {
        enabled: true,
        elapsed_secs: report.elapsed_secs,
        comparison_lag_secs: report.comparison_lag_secs,
        matured_pairs: report.matured_pairs,
        algorithm_name: report.algorithm_name.to_string(),
        cpu_load: map_metric(report.cpu_load),
        cpu_temp_c: report.cpu_temp_c.map(map_metric),
        ram_pct: map_metric(report.ram_pct),
        soc_power_w: map_metric(report.soc_power_w),
        cpu_timeline: map_timeline(report.cpu_timeline),
        temp_timeline: map_timeline(report.temp_timeline),
    };
}

/// Extracts telemetry + optional forecasted 5m CPU temperature & top processes
/// for the live workload classifier and Z-score anomaly radar.
pub fn diagnostics_input_from_metrics(
    m: &SystemMetrics,
    procs: &TopProcesses,
    forecast_temp_5m_c: Option<f32>,
) -> DiagnosticsInput {
    let mut p_core_max = 0.0_f32;
    let mut e_sum = 0.0_f32;
    let mut e_cnt = 0usize;
    for t in &m.tiers {
        let is_e = t.label.starts_with('E') || t.label.starts_with('e');
        for c in &t.cores {
            if is_e || c.label.starts_with('E') || c.label.starts_with('e') {
                e_sum += c.load_pct;
                e_cnt += 1;
            } else {
                p_core_max = p_core_max.max(c.load_pct);
            }
        }
    }
    let e_core_avg = if e_cnt > 0 {
        e_sum / e_cnt as f32
    } else {
        m.cpu_load_pct
    };
    if p_core_max == 0.0 {
        p_core_max = m.cpu_load_pct;
    }

    DiagnosticsInput {
        cpu_load_pct: m.cpu_load_pct,
        p_core_max_pct: p_core_max,
        e_core_avg_pct: e_core_avg,
        gpu_load_pct: m.gpu_load_pct,
        cpu_temp_c: m.cpu_temp,
        cpu_temp_peak_c: m.cpu_temp_max,
        forecast_temp_5m_c,
        soc_power_w: m.soc_power_w,
        gpu_power_w: m.gpu_power_w,
        ane_power_w: m.ane_power_w,
        ram_pressure_pct: m.memory_pressure_pct,
        swap_used_mb: m.swap_used_mb(),
        disk_total_bps: m.disk_read_rate() + m.disk_write_rate(),
        net_total_bps: m.net_in_rate() + m.net_out_rate(),
        top_cpu_process: procs.top_cpu.first().map(|p| p.name.clone()),
        top_ram_process: procs.top_ram.first().map(|p| p.name.clone()),
    }
}

/// Synchronizes heuristic workload, thermal headroom, efficiency score, and anomaly radar into `DashboardSnapshot`.
/// When `enabled` is `false`, clears `dst.diagnostics` without computing `engine.report()`.
pub fn sync_dashboard_diagnostics(
    dst: &mut DashboardSnapshot,
    engine: &DiagnosticsEngine,
    enabled: bool,
) {
    if !enabled {
        dst.diagnostics = DiagnosticsSnapshot::default();
        return;
    }
    let r = engine.report();
    let map_anom = |a: crate::diagnostics::AnomalyRecord| AnomalyBadgeSnapshot {
        label: a.label,
        detail: a.detail,
        severity: a.severity.as_u8(),
        age_secs: a.age_secs,
    };
    dst.diagnostics = DiagnosticsSnapshot {
        enabled: true,
        workload_label: r.workload.label().to_string(),
        workload_level: r.workload.level(),
        thermal_headroom_c: r.thermal_headroom_c,
        throttle_risk: r.throttle_risk.as_u8(),
        efficiency_score: r.efficiency_score,
        active_anomalies: r.active_anomalies,
        latest_anomaly: r.latest_anomaly.map(&map_anom),
        anomalies: r.anomalies.into_iter().map(map_anom).collect(),
    };
}

/// Computes positive reference wattage for proportional per-process wattage attribution.
pub fn reference_power_for_vampire(m: &SystemMetrics) -> f32 {
    if let Some(net) = m.battery_details.and_then(|d| d.net_power_w) {
        if net < -0.2 {
            return net.abs().max(m.soc_power_w);
        }
    }
    if m.soc_power_w > 0.1 {
        m.soc_power_w
    } else {
        m.sys_power_w.max(1.5)
    }
}

/// Synchronizes Battery Vampire, Wakeups & Sleep Drain report into `DashboardSnapshot`.
pub fn sync_dashboard_vampire(
    dst: &mut DashboardSnapshot,
    report: &VampireReport,
    enabled: bool,
) {
    if !enabled {
        dst.vampire = BatteryVampireSnapshot::default();
        return;
    }
    dst.vampire = BatteryVampireSnapshot {
        enabled: true,
        ready: report.ready,
        total_pkg_wakeups_per_sec: report.total_pkg_wakeups_per_sec,
        total_intr_wakeups_per_sec: report.total_intr_wakeups_per_sec,
        top_vampires: report
            .top_vampires
            .iter()
            .map(|v| VampireProcessSnapshot {
                pid: v.pid,
                name: v.name.clone(),
                energy_impact: v.energy_impact,
                cpu_pct: v.cpu_pct,
                pkg_wakeups_per_sec: v.pkg_wakeups_per_sec,
                intr_wakeups_per_sec: v.intr_wakeups_per_sec,
                disk_mb_per_sec: v.disk_mb_per_sec,
                est_watts: v.est_watts,
                preventing_sleep: v.preventing_sleep,
                tag_label: v.tag.label().to_string(),
                severity: v.tag.severity(),
            })
            .collect(),
        sleep_blockers: report
            .sleep_blockers
            .iter()
            .map(|b| SleepBlockerSnapshot {
                pid: b.pid,
                name: b.name.clone(),
                scope: b.scope_label().to_string(),
                reason: b.reason.clone(),
            })
            .collect(),
        last_sleep: report.last_sleep.as_ref().map(|ls| SleepDrainSnapshot {
            duration_secs: ls.duration_secs,
            wake_reason: ls.wake_reason.clone(),
            drain_pct: ls.drain_pct,
            drain_mah: ls.drain_mah,
            drain_pct_per_hr: ls.drain_pct_per_hr,
            on_battery: ls.on_battery,
            dark_wakes_delta: ls.dark_wakes_delta,
            high_sleep_drain: ls.high_sleep_drain,
        }),
        sleep_count: report.pmset_stats.map(|s| s.sleep_count),
        dark_wake_count: report.pmset_stats.map(|s| s.dark_wake_count),
        user_wake_count: report.pmset_stats.map(|s| s.user_wake_count),
    };
}

/// Builds a fresh `DashboardSnapshot` from `(&SystemMetrics, &MetricsHistory, &AppConfig)`.
pub fn build_dashboard_snapshot(
    m: &SystemMetrics,
    history: &MetricsHistory,
    config: &AppConfig,
) -> DashboardSnapshot {
    let mut snap = DashboardSnapshot::default();
    sync_dashboard_snapshot(&mut snap, m, history, config);
    snap
}

/// Formats complete v2.0.0 telemetry text for clipboard copy in the active °C/°F unit.
pub fn format_clipboard_telemetry(m: &SystemMetrics, config: &AppConfig) -> String {
    let unit = config.temp_unit;
    let sym = unit.symbol();
    let fmt_t = |opt: Option<f32>| -> String {
        match opt {
            Some(c) => format!("{:.1} {}", unit.convert(c), sym),
            None => "N/A".to_string(),
        }
    };

    let mut out = format!("--- MacMon v{} Telemetry ---\n", env!("CARGO_PKG_VERSION"));

    if let Some(ref c) = m.chip_name {
        out.push_str(&format!("Hardware: {}\n", c));
    }
    if let Some(ref model) = m.mac_model {
        out.push_str(&format!("Model: {}\n", model));
    }
    if let Some(up) = m.uptime_secs {
        out.push_str(&format!("Uptime: {}\n", SystemMetrics::format_uptime(up)));
    }

    // Thermals
    let cpu_peak_str = match (m.cpu_temp, m.cpu_temp_max) {
        (Some(avg), Some(pk)) if (pk - avg).abs() >= 0.5 => {
            format!(" (Peak {:.1} {})", unit.convert(pk), sym)
        }
        _ => String::new(),
    };
    out.push_str(&format!(
        "CPU Temp: {}{} | GPU Temp: {}\n",
        fmt_t(m.cpu_temp),
        cpu_peak_str,
        fmt_t(m.gpu_temp)
    ));
    if !m.thermal_sensors.is_empty() {
        let sensor_parts: Vec<String> = m
            .thermal_sensors
            .iter()
            .map(|s| format!("{}: {:.1} {}", s.name, unit.convert(s.temp_c), sym))
            .collect();
        out.push_str(&format!("Sensors: {}\n", sensor_parts.join(" | ")));
    }

    // Processor & GPU
    out.push_str(&format!("CPU Load: {:.1}%\n", m.cpu_load_pct));
    for tier in &m.tiers {
        out.push_str(&format!(
            "  {}-Cores: {:.1}% @ {:.2} GHz\n",
            tier.label,
            tier.load_pct,
            tier.freq_mhz as f64 / 1000.0
        ));
        if !tier.cores.is_empty() {
            let core_parts: Vec<String> = tier
                .cores
                .iter()
                .map(|c| {
                    format!(
                        "{}: {:.0}% @ {:.2} GHz",
                        c.label,
                        c.load_pct,
                        c.freq_mhz as f64 / 1000.0
                    )
                })
                .collect();
            out.push_str(&format!("    {}\n", core_parts.join(" | ")));
        }
    }

    if m.gpu_freq_mhz > 0 {
        out.push_str(&format!(
            "GPU: {:.1}% @ {:.2} GHz",
            m.gpu_load_pct,
            m.gpu_freq_mhz as f64 / 1000.0
        ));
    } else {
        out.push_str(&format!("GPU: {:.1}%", m.gpu_load_pct));
    }
    match (m.gpu_mem_in_use_bytes, m.gpu_mem_alloc_bytes) {
        (Some(used), Some(alloc)) => {
            out.push_str(&format!(
                " | VRAM: {} in use / {} alloc\n",
                SystemMetrics::format_bytes(used),
                SystemMetrics::format_bytes(alloc)
            ));
        }
        (Some(used), None) => {
            out.push_str(&format!(" | VRAM: {}\n", SystemMetrics::format_bytes(used)));
        }
        _ => out.push('\n'),
    }

    // Power Rails
    let dc_str = match m.dc_in_power_w {
        Some(dc) => format!(" | DC In {:.2} W", dc),
        None => String::new(),
    };
    out.push_str(&format!(
        "Power: CPU {:.2} W | GPU {:.2} W | ANE {:.2} W | RAM {:.2} W | SoC {:.2} W | Sys {:.2} W{}\n",
        m.cpu_power_w,
        m.gpu_power_w,
        m.ane_power_w,
        m.ram_power_w,
        m.soc_power_w,
        m.sys_power_w,
        dc_str
    ));

    // Memory & Swap
    out.push_str(&format!(
        "RAM: {:.2} GB / {:.2} GB ({:.1}%)\n",
        m.ram_used_gb(),
        m.ram_total_gb(),
        m.ram_pct()
    ));
    if let Some(vm) = m.vm_details {
        out.push_str(&format!(
            "Mach VM: Wired {:.2} GB | Active {:.2} GB | Compressed {:.2} GB | Free {:.2} GB\n",
            vm.wired_gb(),
            vm.active_gb(),
            vm.compressed_gb(),
            vm.free_gb()
        ));
    }
    out.push_str(&format!(
        "Swap: {:.0} MB / {:.0} MB ({:.1}%)\n",
        m.swap_used_mb(),
        m.swap_total_mb(),
        m.swap_pct()
    ));
    if let Some(p) = m.memory_pressure_pct {
        out.push_str(&format!("Pressure: {}%\n", p));
    }

    // Fans
    if m.fans.is_empty() {
        out.push_str("Fans: Fanless / Silent\n");
    } else {
        let parts: Vec<String> = m
            .fans
            .iter()
            .map(|f| {
                if let Some(max) = f.max_rpm {
                    format!("{}: {} RPM (max {})", f.name, f.rpm, max)
                } else {
                    format!("{}: {} RPM", f.name, f.rpm)
                }
            })
            .collect();
        out.push_str(&format!("Fans: {}\n", parts.join(" | ")));
    }

    // Battery
    if let Some(pct) = m.battery_percent {
        out.push_str(&format!(
            "Battery: {}% (Charging: {}, Plugged: {}{})\n",
            pct,
            m.is_charging(),
            m.is_plugged(),
            match m.dc_in_power_w {
                Some(dc) => format!(" | DC In: {:.1} W", dc),
                None => String::new(),
            }
        ));
        if let Some(bd) = m.battery_details {
            let mut parts = Vec::new();
            if let Some(h) = bd.health_pct {
                parts.push(format!("Health: {:.1}%", h));
            }
            if let Some(cyc) = bd.cycle_count {
                parts.push(format!("Cycles: {}", cyc));
            }
            if m.is_charging() {
                if let Some(mins) = bd.time_to_full_mins {
                    parts.push(format!(
                        "{} to full",
                        crate::battery::format_battery_duration(mins)
                    ));
                }
            } else if !m.is_plugged() {
                if let Some(mins) = bd.time_to_empty_mins {
                    parts.push(format!(
                        "{} left",
                        crate::battery::format_battery_duration(mins)
                    ));
                }
            }
            if let Some(w) = bd.adapter_watts {
                parts.push(format!("Adapter: {} W PD", w));
            }
            if let Some(net) = bd.net_power_w {
                parts.push(format!("Net: {:+.1} W", net));
            }
            if !parts.is_empty() {
                out.push_str(&format!("Battery Details: {}\n", parts.join(" | ")));
            }
        }
    } else {
        out.push_str("Battery: N/A (Desktop / AC)\n");
    }

    // Disk & Network
    out.push_str(&format!(
        "Disk I/O: R: {} | W: {}\n",
        SystemMetrics::format_rate(m.disk_read_rate()),
        SystemMetrics::format_rate(m.disk_write_rate())
    ));
    out.push_str(&format!(
        "Network: ↓ {} | ↑ {}\n",
        SystemMetrics::format_rate(m.net_in_rate()),
        SystemMetrics::format_rate(m.net_out_rate())
    ));

    out
}

/// Formats full clipboard telemetry including lazy top processes if collected.
pub fn format_clipboard_telemetry_with_processes(
    m: &SystemMetrics,
    config: &AppConfig,
    procs: &TopProcesses,
) -> String {
    let mut out = format_clipboard_telemetry(m, config);
    if !procs.top_cpu.is_empty() {
        let items: Vec<String> = procs
            .top_cpu
            .iter()
            .take(5)
            .map(|p| format!("{} ({:.1}%)", p.name, p.cpu_pct))
            .collect();
        out.push_str(&format!("Top CPU: {}\n", items.join(" | ")));
    }
    if !procs.top_ram.is_empty() {
        let items: Vec<String> = procs
            .top_ram
            .iter()
            .take(5)
            .map(|p| format!("{} ({})", p.name, format_mem_compact(p.mem_bytes)))
            .collect();
        out.push_str(&format!("Top RAM: {}\n", items.join(" | ")));
    }
    out
}

// ============================================================================
// Menu Action Tags & Pure Config Action Dispatcher
// ============================================================================

pub const TAG_STYLE_COMPACT: isize = 101;
pub const TAG_STYLE_ICONS: isize = 102;
pub const TAG_STYLE_MINIMAL: isize = 103;
pub const TAG_STYLE_DETAILED: isize = 104;

pub const TAG_INTERVAL_1S: isize = 201;
pub const TAG_INTERVAL_2S: isize = 202;
pub const TAG_INTERVAL_3S: isize = 203;
pub const TAG_INTERVAL_5S: isize = 205;

pub const TAG_COPY_STATS: isize = 301;
pub const TAG_PURGE_MEMORY: isize = 302;
pub const TAG_LAUNCH_AT_LOGIN: isize = 303;
pub const TAG_TOGGLE_HUD: isize = 304;
pub const TAG_TOGGLE_FORECAST: isize = 305;
pub const TAG_EXPORT_REPORT: isize = 306;
pub const TAG_TOGGLE_SILICON_DIE: isize = 307;
pub const TAG_TOGGLE_BATTERY_VAMPIRE: isize = 308;

// Menu Bar Metric Toggles
pub const TAG_MB_MINI_GRAPH: isize = 401;
pub const TAG_MB_TEMP: isize = 402;
pub const TAG_MB_CPU_LOAD: isize = 403;
pub const TAG_MB_RAM: isize = 404;
pub const TAG_MB_SWAP: isize = 405;
pub const TAG_MB_POWER: isize = 406;

// Dropdown Section Toggles
pub const TAG_SEC_CHARTS: isize = 501;
pub const TAG_SEC_PER_CORE: isize = 502;
pub const TAG_SEC_THERMALS: isize = 503;
pub const TAG_SEC_MEMORY: isize = 504;
pub const TAG_SEC_ACTIVITY: isize = 505;
pub const TAG_SEC_PROCESSES: isize = 506;
pub const TAG_HIGH_CONTRAST: isize = 507;

// Temperature Unit Toggles
pub const TAG_TEMP_CELSIUS: isize = 601;
pub const TAG_TEMP_FAHRENHEIT: isize = 602;

// Theme Style Toggles
pub const TAG_THEME_DEFAULT: isize = 701;
pub const TAG_THEME_GRAYSCALE: isize = 702;

/// Applies a settings menu action tag to `config`. Returns `true` if `config` was handled.
pub fn apply_config_action(config: &mut AppConfig, tag: isize) -> bool {
    match tag {
        TAG_STYLE_COMPACT => config.style = DisplayStyle::Compact,
        TAG_STYLE_ICONS => config.style = DisplayStyle::WithIcons,
        TAG_STYLE_MINIMAL => config.style = DisplayStyle::Minimal,
        TAG_STYLE_DETAILED => config.style = DisplayStyle::Detailed,

        TAG_INTERVAL_1S => config.interval_secs = 1,
        TAG_INTERVAL_2S => config.interval_secs = 2,
        TAG_INTERVAL_3S => config.interval_secs = 3,
        TAG_INTERVAL_5S => config.interval_secs = 5,

        TAG_MB_MINI_GRAPH => config.menubar.show_mini_graph = !config.menubar.show_mini_graph,
        TAG_MB_TEMP => config.menubar.show_temp = !config.menubar.show_temp,
        TAG_MB_CPU_LOAD => config.menubar.show_cpu_load = !config.menubar.show_cpu_load,
        TAG_MB_RAM => config.menubar.show_ram = !config.menubar.show_ram,
        TAG_MB_SWAP => config.menubar.show_swap = !config.menubar.show_swap,
        TAG_MB_POWER => config.menubar.show_power = !config.menubar.show_power,

        TAG_SEC_CHARTS => config.sections.show_charts = !config.sections.show_charts,
        TAG_SEC_PER_CORE => config.sections.show_per_core = !config.sections.show_per_core,
        TAG_SEC_THERMALS => config.sections.show_thermals = !config.sections.show_thermals,
        TAG_SEC_MEMORY => config.sections.show_memory = !config.sections.show_memory,
        TAG_SEC_ACTIVITY => config.sections.show_activity = !config.sections.show_activity,
        TAG_SEC_PROCESSES => config.sections.show_processes = !config.sections.show_processes,
        TAG_HIGH_CONTRAST => config.high_contrast_borders = !config.high_contrast_borders,
        TAG_TOGGLE_HUD => config.hud.enabled = !config.hud.enabled,
        TAG_TOGGLE_FORECAST => config.forecast_enabled = !config.forecast_enabled,
        TAG_TOGGLE_SILICON_DIE => config.silicon_die_enabled = !config.silicon_die_enabled,
        TAG_TOGGLE_BATTERY_VAMPIRE => {
            config.battery_vampire_enabled = !config.battery_vampire_enabled
        }

        TAG_TEMP_CELSIUS => config.temp_unit = TempUnit::Celsius,
        TAG_TEMP_FAHRENHEIT => config.temp_unit = TempUnit::Fahrenheit,

        TAG_THEME_DEFAULT => config.theme_style = crate::config::ThemeStyle::Default,
        TAG_THEME_GRAYSCALE => config.theme_style = crate::config::ThemeStyle::Grayscale,

        _ => return false,
    }
    true
}

// ============================================================================
// Lazy Dropdown Rendering Coordinator (Testable & Zero-Work While Menu Closed)
// ============================================================================

/// Coordinates lazy dropdown & HUD snapshot synchronization so ZERO dropdown snapshot
/// rebuilds, `NSView` repaints, or process syscalls occur while the menu is closed.
pub struct LazyRenderState {
    pub menu_is_open: AtomicBool,
    pub hud_is_open: AtomicBool,
    pub needs_redraw: AtomicBool,
    pub dropdown_redraw_count: AtomicU64,
    pub hud_redraw_count: AtomicU64,
    pub process_sample_count: AtomicU64,
    pub forecast_sample_count: AtomicU64,
    pub diagnostics_sample_count: AtomicU64,
    pub vampire_sample_count: AtomicU64,
    pub history: MetricsHistory,
    pub forecast_engine: ForecastEngine,
    pub last_forecast_tick: Option<std::time::Instant>,
    pub diagnostics_engine: DiagnosticsEngine,
    pub last_diag_tick: Option<std::time::Instant>,
    pub latest_metrics: Option<SystemMetrics>,
    pub process_sampler: ProcessSampler,
    pub latest_processes: TopProcesses,
    pub processes_warming_up: bool,
    pub vampire_sampler: VampireSampler,
    pub latest_vampires: VampireReport,
    pub vampires_warming_up: bool,
    pub shared_snapshot: Arc<Mutex<DashboardSnapshot>>,
}

impl LazyRenderState {
    pub fn new(config: &AppConfig) -> Self {
        let mut initial = DashboardSnapshot::default();
        initial.app_version = env!("CARGO_PKG_VERSION").to_string();
        initial.visibility = render_visibility_from_config(config);
        initial.temp_scale = temp_scale_from_unit(config.temp_unit);
        initial.high_contrast_borders = config.high_contrast_borders;
        initial.theme_style = theme_style_from_config(config.theme_style);

        Self {
            menu_is_open: AtomicBool::new(false),
            hud_is_open: AtomicBool::new(config.hud.enabled),
            needs_redraw: AtomicBool::new(true),
            dropdown_redraw_count: AtomicU64::new(0),
            hud_redraw_count: AtomicU64::new(0),
            process_sample_count: AtomicU64::new(0),
            forecast_sample_count: AtomicU64::new(0),
            diagnostics_sample_count: AtomicU64::new(0),
            vampire_sample_count: AtomicU64::new(0),
            history: MetricsHistory::new(),
            forecast_engine: ForecastEngine::new(),
            last_forecast_tick: None,
            diagnostics_engine: DiagnosticsEngine::new(),
            last_diag_tick: None,
            latest_metrics: None,
            process_sampler: ProcessSampler::new(),
            latest_processes: TopProcesses::default(),
            processes_warming_up: false,
            vampire_sampler: VampireSampler::new(),
            latest_vampires: VampireReport::default(),
            vampires_warming_up: false,
            shared_snapshot: Arc::new(Mutex::new(initial)),
        }
    }

    pub fn is_menu_open(&self) -> bool {
        self.menu_is_open.load(Ordering::SeqCst)
    }

    pub fn is_hud_open(&self) -> bool {
        self.hud_is_open.load(Ordering::SeqCst)
    }

    pub fn dropdown_redraws(&self) -> u64 {
        self.dropdown_redraw_count.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn hud_redraws(&self) -> u64 {
        self.hud_redraw_count.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn process_samples(&self) -> u64 {
        self.process_sample_count.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn forecast_samples(&self) -> u64 {
        self.forecast_sample_count.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn diagnostics_samples(&self) -> u64 {
        self.diagnostics_sample_count.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn vampire_samples(&self) -> u64 {
        self.vampire_sample_count.load(Ordering::SeqCst)
    }

    /// Records a new metrics tick and returns `true` if dropdown cards must redraw.
    #[allow(dead_code)]
    pub fn on_metrics_tick(&mut self, m: SystemMetrics, config: &AppConfig) -> bool {
        self.on_metrics_tick_with_hud(m, config).0
    }

    /// Records a new metrics tick and returns `(redraw_dropdown, redraw_hud)`.
    ///
    /// - When `config.forecast_enabled` is `false`: performs ZERO `forecast_engine` work.
    /// - When BOTH menu and HUD are closed: performs ZERO snapshot rebuilds and ZERO process syscalls.
    /// - When ONLY HUD is open: syncs snapshot for HUD, performs ZERO dropdown redraws and ZERO process syscalls.
    /// - When menu is open: samples processes lazily (if enabled) and syncs dropdown (+ HUD if open).
    pub fn on_metrics_tick_with_hud(
        &mut self,
        m: SystemMetrics,
        config: &AppConfig,
    ) -> (bool, bool) {
        self.history.push(&m);
        if config.forecast_enabled {
            let dt_secs = self
                .last_forecast_tick
                .map(|t| t.elapsed().as_secs_f32().clamp(0.1, 30.0))
                .unwrap_or(config.interval_secs.max(1) as f32);
            self.last_forecast_tick = Some(std::time::Instant::now());
            self.forecast_engine
                .push_sample(forecast_input_from_metrics(&m), dt_secs);
            self.forecast_sample_count.fetch_add(1, Ordering::SeqCst);
        } else {
            self.last_forecast_tick = None;
        }
        let menu_open = self.is_menu_open();
        let hud_open = self.is_hud_open();

        if config.battery_vampire_enabled {
            let bat_mah = m.battery_details.and_then(|d| d.current_capacity_mah);
            self.vampire_sampler.sleep_tracker.observe_tick(
                m.battery_percent,
                bat_mah,
                m.is_plugged(),
                m.sleep_stats,
            );
            if menu_open {
                let ref_w = reference_power_for_vampire(&m);
                self.latest_vampires = self.vampire_sampler.sample(5, ref_w);
                self.vampire_sample_count.fetch_add(1, Ordering::SeqCst);
                self.vampires_warming_up = !self.latest_vampires.ready;
            }
        }

        self.latest_metrics = Some(m);
        self.needs_redraw.store(true, Ordering::SeqCst);

        if menu_open && config.sections.show_processes {
            self.latest_processes = self.process_sampler.sample(5);
            self.process_sample_count.fetch_add(1, Ordering::SeqCst);
            self.processes_warming_up = !self.latest_processes.cpu_ready;
        }

        if config.silicon_die_enabled {
            let dt_secs = self
                .last_diag_tick
                .map(|t| t.elapsed().as_secs_f32().clamp(0.1, 30.0))
                .unwrap_or(config.interval_secs.max(1) as f32);
            self.last_diag_tick = Some(std::time::Instant::now());
            let f_temp = if config.forecast_enabled {
                self.forecast_engine
                    .report()
                    .cpu_temp_c
                    .map(|t| t.predicted_5m)
            } else {
                None
            };
            if let Some(ref live_m) = self.latest_metrics {
                let diag_in = diagnostics_input_from_metrics(live_m, &self.latest_processes, f_temp);
                self.diagnostics_engine.push_sample(&diag_in, dt_secs);
                self.diagnostics_sample_count.fetch_add(1, Ordering::SeqCst);
            }
        } else {
            self.last_diag_tick = None;
        }

        if menu_open || hud_open {
            self.sync_snapshot_now(config, menu_open, hud_open);
            (menu_open, hud_open)
        } else {
            (false, false)
        }
    }

    /// Handles toggling Battery Vampire & Wakeups Tracker ON or OFF.
    pub fn on_battery_vampire_toggled(&mut self, enabled: bool, config: &AppConfig) {
        self.vampire_sampler.reset_all();
        self.latest_vampires = VampireReport::default();
        self.vampires_warming_up = false;
        self.needs_redraw.store(true, Ordering::SeqCst);

        if enabled {
            if let Some(ref m) = self.latest_metrics {
                let bat_mah = m.battery_details.and_then(|d| d.current_capacity_mah);
                self.vampire_sampler.sleep_tracker.observe_tick(
                    m.battery_percent,
                    bat_mah,
                    m.is_plugged(),
                    m.sleep_stats,
                );
                if self.is_menu_open() {
                    let ref_w = reference_power_for_vampire(m);
                    self.latest_vampires = self.vampire_sampler.sample(5, ref_w);
                    self.vampire_sample_count.fetch_add(1, Ordering::SeqCst);
                    self.vampires_warming_up = !self.latest_vampires.ready;
                }
            }
            if self.is_menu_open() {
                self.sync_snapshot_now(config, true, self.is_hud_open());
            }
        } else {
            let mut guard = match self.shared_snapshot.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.visibility.show_battery_vampire = false;
            guard.vampire = BatteryVampireSnapshot::default();
        }
    }

    /// Handles toggling Silicon Die & Anomaly Radar ON or OFF.
    pub fn on_silicon_die_toggled(&mut self, enabled: bool, config: &AppConfig) {
        self.diagnostics_engine.reset();
        self.last_diag_tick = None;
        self.needs_redraw.store(true, Ordering::SeqCst);

        if enabled {
            if let Some(ref m) = self.latest_metrics {
                let dt_secs = config.interval_secs.max(1) as f32;
                let f_temp = if config.forecast_enabled {
                    self.forecast_engine
                        .report()
                        .cpu_temp_c
                        .map(|t| t.predicted_5m)
                } else {
                    None
                };
                let diag_in = diagnostics_input_from_metrics(m, &self.latest_processes, f_temp);
                self.diagnostics_engine.push_sample(&diag_in, dt_secs);
                self.last_diag_tick = Some(std::time::Instant::now());
                self.diagnostics_sample_count.fetch_add(1, Ordering::SeqCst);
            }
            if self.is_menu_open() {
                self.sync_snapshot_now(config, true, self.is_hud_open());
            }
        } else {
            let mut guard = match self.shared_snapshot.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.visibility.show_silicon_die = false;
            guard.diagnostics = DiagnosticsSnapshot::default();
        }
    }

    /// Builds a complete up-to-date `DashboardSnapshot` for on-demand HTML report export.
    pub fn build_report_snapshot(&self, config: &AppConfig) -> DashboardSnapshot {
        let mut snap = DashboardSnapshot::default();
        if let Some(ref m) = self.latest_metrics {
            sync_dashboard_snapshot(&mut snap, m, &self.history, config);
        } else {
            snap = match self.shared_snapshot.lock() {
                Ok(g) => g.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };
            snap.app_version = env!("CARGO_PKG_VERSION").to_string();
            snap.visibility = render_visibility_from_config(config);
            snap.temp_scale = temp_scale_from_unit(config.temp_unit);
            snap.high_contrast_borders = config.high_contrast_borders;
            snap.theme_style = theme_style_from_config(config.theme_style);
        }
        sync_dashboard_processes(&mut snap, &self.latest_processes, self.processes_warming_up);
        sync_dashboard_forecast(&mut snap, &self.forecast_engine, config.forecast_enabled);
        sync_dashboard_diagnostics(&mut snap, &self.diagnostics_engine, config.silicon_die_enabled);
        if config.battery_vampire_enabled {
            if self.latest_vampires.ready {
                sync_dashboard_vampire(&mut snap, &self.latest_vampires, true);
            } else {
                let ref_w = self
                    .latest_metrics
                    .as_ref()
                    .map(reference_power_for_vampire)
                    .unwrap_or(8.0);
                let mut vs = VampireSampler::new();
                vs.sleep_tracker.last_session = self.vampire_sampler.sleep_tracker.last_session.clone();
                vs.sleep_tracker.latest_pmset = self.vampire_sampler.sleep_tracker.latest_pmset;
                let report = vs.sample_blocking(200, 5, ref_w);
                sync_dashboard_vampire(&mut snap, &report, true);
            }
        } else {
            sync_dashboard_vampire(&mut snap, &VampireReport::default(), false);
        }
        snap
    }

    /// Handles toggling 5-Minute Forecast mode ON or OFF.
    ///
    /// - OFF -> ON: resets `forecast_engine` & `last_forecast_tick`, and immediately feeds one
    ///   initial sample from `latest_metrics` (if available) so the card initializes cleanly.
    /// - ON -> OFF: resets `forecast_engine` & clears `last_forecast_tick` so no stale history
    ///   lingers, and immediately clears `shared_snapshot.forecast` without computing a report.
    pub fn on_forecast_toggled(&mut self, enabled: bool, config: &AppConfig) {
        self.forecast_engine.reset();
        self.last_forecast_tick = None;
        self.needs_redraw.store(true, Ordering::SeqCst);

        if enabled {
            if let Some(ref m) = self.latest_metrics {
                let dt_secs = config.interval_secs.max(1) as f32;
                self.forecast_engine
                    .push_sample(forecast_input_from_metrics(m), dt_secs);
                self.last_forecast_tick = Some(std::time::Instant::now());
                self.forecast_sample_count.fetch_add(1, Ordering::SeqCst);
            }
            if self.is_menu_open() {
                self.sync_snapshot_now(config, true, self.is_hud_open());
            }
        } else {
            let mut guard = match self.shared_snapshot.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.visibility.show_forecast = false;
            guard.forecast = ForecastSnapshot::default();
        }
    }

    /// Called when `NSMenuDelegate::menuWillOpen:` fires.
    /// Marks menu open, takes an immediate process/vampire snapshot if enabled, and pushes `DashboardSnapshot`.
    pub fn on_menu_will_open(&mut self, config: &AppConfig) -> bool {
        self.menu_is_open.store(true, Ordering::SeqCst);
        let sampled_procs = if config.sections.show_processes {
            self.latest_processes = self.process_sampler.sample(5);
            self.process_sample_count.fetch_add(1, Ordering::SeqCst);
            self.processes_warming_up = !self.latest_processes.cpu_ready;
            true
        } else {
            self.processes_warming_up = false;
            false
        };

        let sampled_vamp = if config.battery_vampire_enabled {
            let ref_w = self
                .latest_metrics
                .as_ref()
                .map(reference_power_for_vampire)
                .unwrap_or(8.0);
            self.latest_vampires = self.vampire_sampler.sample(5, ref_w);
            self.vampire_sample_count.fetch_add(1, Ordering::SeqCst);
            self.vampires_warming_up = !self.latest_vampires.ready;
            true
        } else {
            self.vampires_warming_up = false;
            false
        };

        if self.needs_redraw.load(Ordering::SeqCst)
            || self.dropdown_redraws() == 0
            || sampled_procs
            || sampled_vamp
        {
            self.sync_snapshot_now(config, true, false);
            true
        } else {
            false
        }
    }

    /// Runs the quick 250ms post-open delta sample ONLY if the menu is still open.
    pub fn on_process_warmup_sample(&mut self, config: &AppConfig) -> bool {
        if !self.is_menu_open()
            || (!config.sections.show_processes && !config.battery_vampire_enabled)
        {
            return false;
        }
        if config.sections.show_processes {
            self.latest_processes = self.process_sampler.sample(5);
            self.process_sample_count.fetch_add(1, Ordering::SeqCst);
            self.processes_warming_up = false;
        }
        if config.battery_vampire_enabled {
            let ref_w = self
                .latest_metrics
                .as_ref()
                .map(reference_power_for_vampire)
                .unwrap_or(8.0);
            self.latest_vampires = self.vampire_sampler.sample(5, ref_w);
            self.vampire_sample_count.fetch_add(1, Ordering::SeqCst);
            self.vampires_warming_up = false;
        }
        self.sync_snapshot_now(config, true, self.is_hud_open());
        true
    }

    /// Called when `NSMenuDelegate::menuDidClose:` fires.
    /// Clears tracked process CPU/rusage history for zero idle memory/CPU overhead.
    pub fn on_menu_did_close(&mut self) {
        self.menu_is_open.store(false, Ordering::SeqCst);
        self.process_sampler.clear();
        self.processes_warming_up = false;
        self.vampire_sampler.clear_process_history();
        self.vampires_warming_up = false;
    }

    /// Updates HUD open state and syncs snapshot immediately when shown.
    pub fn on_hud_visibility_changed(&mut self, visible: bool, config: &AppConfig) {
        self.hud_is_open.store(visible, Ordering::SeqCst);
        if visible {
            self.sync_snapshot_now(config, false, true);
        }
    }

    /// Marks dropdown/HUD preferences dirty after a config change; syncs immediately only if visible.
    pub fn on_config_changed(&mut self, config: &AppConfig) -> bool {
        self.needs_redraw.store(true, Ordering::SeqCst);
        let menu_open = self.is_menu_open();
        let hud_open = self.is_hud_open();

        if menu_open && config.sections.show_processes && self.process_sampler.is_cold() {
            self.latest_processes = self.process_sampler.sample(5);
            self.process_sample_count.fetch_add(1, Ordering::SeqCst);
            self.processes_warming_up = !self.latest_processes.cpu_ready;
        }
        if menu_open && config.battery_vampire_enabled && self.vampire_sampler.is_cold() {
            let ref_w = self
                .latest_metrics
                .as_ref()
                .map(reference_power_for_vampire)
                .unwrap_or(8.0);
            self.latest_vampires = self.vampire_sampler.sample(5, ref_w);
            self.vampire_sample_count.fetch_add(1, Ordering::SeqCst);
            self.vampires_warming_up = !self.latest_vampires.ready;
        }

        if menu_open || hud_open {
            self.sync_snapshot_now(config, menu_open, hud_open);
            menu_open
        } else {
            false
        }
    }

    fn sync_snapshot_now(&mut self, config: &AppConfig, count_dropdown: bool, count_hud: bool) {
        let mut guard = match self.shared_snapshot.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(ref m) = self.latest_metrics {
            sync_dashboard_snapshot(&mut guard, m, &self.history, config);
        } else {
            guard.app_version = env!("CARGO_PKG_VERSION").to_string();
            guard.visibility = render_visibility_from_config(config);
            guard.temp_scale = temp_scale_from_unit(config.temp_unit);
            guard.high_contrast_borders = config.high_contrast_borders;
            guard.theme_style = theme_style_from_config(config.theme_style);
        }
        sync_dashboard_processes(&mut guard, &self.latest_processes, self.processes_warming_up);
        if count_dropdown {
            sync_dashboard_forecast(&mut guard, &self.forecast_engine, config.forecast_enabled);
            sync_dashboard_diagnostics(&mut guard, &self.diagnostics_engine, config.silicon_die_enabled);
            sync_dashboard_vampire(&mut guard, &self.latest_vampires, config.battery_vampire_enabled);
            self.needs_redraw.store(false, Ordering::SeqCst);
            self.dropdown_redraw_count.fetch_add(1, Ordering::SeqCst);
        } else {
            if !config.forecast_enabled {
                guard.forecast = ForecastSnapshot::default();
            }
            if !config.silicon_die_enabled {
                guard.diagnostics = DiagnosticsSnapshot::default();
            }
            if !config.battery_vampire_enabled {
                guard.vampire = BatteryVampireSnapshot::default();
            }
        }
        if count_hud {
            self.hud_redraw_count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

// ============================================================================
// Global Shared State & TrayUi (AppKit NSStatusItem + Custom NSView Cards)
// ============================================================================

pub static SHARED_INTERVAL_SECS: AtomicU64 = AtomicU64::new(2);
pub static SHARED_TRAY: OnceLock<Arc<Mutex<TrayUi>>> = OnceLock::new();

pub struct TrayUi {
    pub _status_item: Id,
    pub status_button: Id,
    pub menu: Id,
    pub _action_handler: Id,

    // Graphical dashboard cards (indexed by CardKind 0..CardKind::COUNT)
    pub card_items: [Id; CardKind::COUNT],
    pub card_views: [Id; CardKind::COUNT],

    // Action items
    pub item_purge: Id,
    pub _item_copy_stats: Id,
    pub item_export_report: Id,
    pub item_toggle_hud: Id,
    pub item_toggle_forecast: Id,
    pub item_toggle_silicon_die: Id,
    pub item_toggle_battery_vampire: Id,
    pub item_launch_at_login: Id,

    // Display Style items
    pub item_style_compact: Id,
    pub item_style_icons: Id,
    pub item_style_minimal: Id,
    pub item_style_detailed: Id,

    // Menu Bar Metrics items
    pub item_mb_mini_graph: Id,
    pub item_mb_temp: Id,
    pub item_mb_cpu_load: Id,
    pub item_mb_ram: Id,
    pub item_mb_swap: Id,
    pub item_mb_power: Id,

    // Dropdown Sections items
    pub item_sec_charts: Id,
    pub item_sec_per_core: Id,
    pub item_sec_thermals: Id,
    pub item_sec_memory: Id,
    pub item_sec_activity: Id,
    pub item_sec_processes: Id,

    // Styles submenu items
    pub item_theme_default: Id,
    pub item_theme_grayscale: Id,
    pub item_high_contrast: Id,

    // Temperature Unit items
    pub item_temp_celsius: Id,
    pub item_temp_fahrenheit: Id,

    // Interval items
    pub item_interval_1s: Id,
    pub item_interval_2s: Id,
    pub item_interval_3s: Id,
    pub item_interval_5s: Id,

    // Floating HUD overlay & state
    pub floating_hud: FloatingHud,
    pub config: AppConfig,
    pub render_state: LazyRenderState,
    menubar_cpu_scratch: Vec<f32>,
}

unsafe impl Send for TrayUi {}
unsafe impl Sync for TrayUi {}

impl Drop for TrayUi {
    fn drop(&mut self) {
        with_autorelease_pool(|| unsafe {
            if !self.menu.is_null() {
                let _: () = msg_send![self.menu, setDelegate: NIL];
            }
            if !self._status_item.is_null() {
                let _: () = msg_send![self._status_item, release];
                self._status_item = NIL;
            }
            if !self._action_handler.is_null() {
                let _: () = msg_send![self._action_handler, release];
                self._action_handler = NIL;
            }
        });
    }
}

impl TrayUi {
    pub fn new(config: AppConfig) -> Self {
        with_autorelease_pool(|| unsafe {
            // Ensure application icon is recognized cleanly by macOS
            setup_app_icon();

            // Register Action Handler + NSMenuDelegate Class
            register_action_handler_class();

            let handler_cls = Class::get("MacMonActionHandler").expect("MacMonActionHandler");
            let handler: Id = msg_send![handler_cls, alloc];
            let handler: Id = msg_send![handler, init];

            // 1. Status Item in macOS menu bar (retain explicitly because we drain this pool)
            let status_bar_cls = Class::get("NSStatusBar").expect("NSStatusBar");
            let status_bar: Id = msg_send![status_bar_cls, systemStatusBar];
            let status_item: Id = msg_send![status_bar, statusItemWithLength: -1.0f64];
            let _: Id = msg_send![status_item, retain];

            let button: Id = msg_send![status_item, button];

            // Monospaced digit font prevents horizontal menu bar width jitter
            let font = ns_font(12.5, FONT_WEIGHT_REGULAR, true);
            let _: () = msg_send![button, setFont: font];

            let initial_title = ns_string_auto("--°C");
            let _: () = msg_send![button, setTitle: initial_title];

            // 2. Root NSMenu + NSMenuDelegate for lazy rendering
            let menu_cls = Class::get("NSMenu").expect("NSMenu");
            let item_cls = Class::get("NSMenuItem").expect("NSMenuItem");

            let menu: Id = msg_send![menu_cls, alloc];
            let menu: Id = msg_send![menu, init];
            let menu: Id = msg_send![menu, autorelease];
            let _: () = msg_send![menu, setAutoenablesItems: NO as BOOL];
            let _: () = msg_send![menu, setDelegate: handler];

            // 3. Lazy render state + 7 custom native Retina NSView dashboard cards
            let render_state = LazyRenderState::new(&config);
            let vis = render_visibility_from_config(&config);
            let mut card_items = [NIL; CardKind::COUNT];
            let mut card_views = [NIL; CardKind::COUNT];

            for kind in CardKind::ALL {
                let idx = kind.as_tag() as usize;
                let view =
                    graphics::create_card_view(kind, Arc::clone(&render_state.shared_snapshot));
                let hidden = !kind.is_visible(vis);
                let item = add_card_item(menu, view, hidden);
                card_views[idx] = view;
                card_items[idx] = item;
            }

            add_separator(menu);

            // 4. Quick Actions
            let item_purge = add_action_item(
                menu,
                handler,
                "🧹 Purge Inactive Memory",
                TAG_PURGE_MEMORY,
            );
            let item_copy_stats = add_action_item(
                menu,
                handler,
                "📋 Copy Telemetry to Clipboard",
                TAG_COPY_STATS,
            );
            let item_export_report = add_action_item(
                menu,
                handler,
                "📊 Export HTML Diagnostic Report",
                TAG_EXPORT_REPORT,
            );
            let item_toggle_hud = add_action_item(
                menu,
                handler,
                "📌 Pin Floating HUD",
                TAG_TOGGLE_HUD,
            );
            let item_toggle_forecast = add_action_item(
                menu,
                handler,
                "📈 5-Min Forecast Mode",
                TAG_TOGGLE_FORECAST,
            );
            let item_toggle_silicon_die = add_action_item(
                menu,
                handler,
                "🔬 Silicon Die & Radar",
                TAG_TOGGLE_SILICON_DIE,
            );
            let item_toggle_battery_vampire = add_action_item(
                menu,
                handler,
                "🔋 Battery Vampire & Wakeups",
                TAG_TOGGLE_BATTERY_VAMPIRE,
            );

            // Floating HUD overlay panel (non-activating translucent vibrancy)
            let mut floating_hud = FloatingHud::new(
                Arc::clone(&render_state.shared_snapshot),
                on_hud_closed_from_panel,
                on_hud_moved_from_panel,
            );
            if config.hud.enabled {
                floating_hud.show((config.hud.x, config.hud.y));
            }

            add_separator(menu);

            // 5. Display Style Submenu
            let style_menu = add_submenu(menu, "Display Style");
            let item_style_compact = add_action_item(
                style_menu,
                handler,
                "Compact  (42°C  12%  8.2G)",
                TAG_STYLE_COMPACT,
            );
            let item_style_icons = add_action_item(
                style_menu,
                handler,
                "With Icons  (🌡 42°C  ⚡ 12%  🧠 8.2G)",
                TAG_STYLE_ICONS,
            );
            let item_style_minimal = add_action_item(
                style_menu,
                handler,
                "Minimal  (42° 12% 8G)",
                TAG_STYLE_MINIMAL,
            );
            let item_style_detailed = add_action_item(
                style_menu,
                handler,
                "Detailed  (CPU: 42°C 12% | RAM: 8.2G)",
                TAG_STYLE_DETAILED,
            );

            // 6. Menu Bar Metrics Submenu
            let menubar_menu = add_submenu(menu, "Menu Bar Metrics");
            let item_mb_mini_graph = add_action_item(
                menubar_menu,
                handler,
                "Mini-Graph Widget",
                TAG_MB_MINI_GRAPH,
            );
            let item_mb_temp =
                add_action_item(menubar_menu, handler, "CPU Temperature", TAG_MB_TEMP);
            let item_mb_cpu_load =
                add_action_item(menubar_menu, handler, "CPU Load", TAG_MB_CPU_LOAD);
            let item_mb_ram = add_action_item(menubar_menu, handler, "RAM Usage", TAG_MB_RAM);
            let item_mb_swap = add_action_item(menubar_menu, handler, "Swap Usage", TAG_MB_SWAP);
            let item_mb_power =
                add_action_item(menubar_menu, handler, "SoC Power", TAG_MB_POWER);

            // 7. Dropdown Sections Submenu
            let sections_menu = add_submenu(menu, "Dropdown Sections");
            let item_sec_charts =
                add_action_item(sections_menu, handler, "History Charts", TAG_SEC_CHARTS);
            let item_sec_per_core =
                add_action_item(sections_menu, handler, "Per-Core Bars", TAG_SEC_PER_CORE);
            let item_sec_thermals = add_action_item(
                sections_menu,
                handler,
                "Detailed Thermals",
                TAG_SEC_THERMALS,
            );
            let item_sec_memory = add_action_item(
                sections_menu,
                handler,
                "Memory & Pressure",
                TAG_SEC_MEMORY,
            );
            let item_sec_activity = add_action_item(
                sections_menu,
                handler,
                "Power & Activity",
                TAG_SEC_ACTIVITY,
            );
            let item_sec_processes = add_action_item(
                sections_menu,
                handler,
                "Top Processes",
                TAG_SEC_PROCESSES,
            );

            // 7b. Styles Submenu
            let styles_menu = add_submenu(menu, "Styles");
            let item_theme_default =
                add_action_item(styles_menu, handler, "Default", TAG_THEME_DEFAULT);
            let item_theme_grayscale =
                add_action_item(styles_menu, handler, "Grayscale", TAG_THEME_GRAYSCALE);
            add_separator(styles_menu);
            let item_high_contrast = add_action_item(
                styles_menu,
                handler,
                "High Contrast Borders",
                TAG_HIGH_CONTRAST,
            );

            // 8. Temperature Unit Submenu
            let temp_menu = add_submenu(menu, "Temperature Unit");
            let item_temp_celsius =
                add_action_item(temp_menu, handler, "Celsius (°C)", TAG_TEMP_CELSIUS);
            let item_temp_fahrenheit =
                add_action_item(temp_menu, handler, "Fahrenheit (°F)", TAG_TEMP_FAHRENHEIT);

            // 9. Update Interval Submenu
            let interval_menu = add_submenu(menu, "Update Interval");
            let item_interval_1s =
                add_action_item(interval_menu, handler, "1 second", TAG_INTERVAL_1S);
            let item_interval_2s = add_action_item(
                interval_menu,
                handler,
                "2 seconds (recommended)",
                TAG_INTERVAL_2S,
            );
            let item_interval_3s =
                add_action_item(interval_menu, handler, "3 seconds", TAG_INTERVAL_3S);
            let item_interval_5s = add_action_item(
                interval_menu,
                handler,
                "5 seconds (battery saver)",
                TAG_INTERVAL_5S,
            );

            add_separator(menu);

            // 10. Launch at Login
            let item_launch_at_login = add_action_item(
                menu,
                handler,
                "Launch at Login",
                TAG_LAUNCH_AT_LOGIN,
            );

            add_separator(menu);

            // 11. Quit item (⌘Q)
            let quit_item: Id = msg_send![item_cls, alloc];
            let quit_title = ns_string_auto("Quit MacMon");
            let q_key = ns_string_auto("q");
            let quit_item: Id = msg_send![
                quit_item,
                initWithTitle: quit_title
                action: sel!(terminate:)
                keyEquivalent: q_key
            ];
            let quit_item: Id = msg_send![quit_item, autorelease];
            let _: () = msg_send![menu, addItem: quit_item];

            // Attach menu to status item (retains `menu`)
            let _: () = msg_send![status_item, setMenu: menu];

            SHARED_INTERVAL_SECS.store(config.interval_secs.max(1), Ordering::SeqCst);

            let tray = Self {
                _status_item: status_item,
                status_button: button,
                menu,
                _action_handler: handler,

                card_items,
                card_views,

                item_purge,
                _item_copy_stats: item_copy_stats,
                item_export_report,
                item_toggle_hud,
                item_toggle_forecast,
                item_toggle_silicon_die,
                item_toggle_battery_vampire,
                item_launch_at_login,

                item_style_compact,
                item_style_icons,
                item_style_minimal,
                item_style_detailed,

                item_mb_mini_graph,
                item_mb_temp,
                item_mb_cpu_load,
                item_mb_ram,
                item_mb_swap,
                item_mb_power,

                item_sec_charts,
                item_sec_per_core,
                item_sec_thermals,
                item_sec_memory,
                item_sec_activity,
                item_sec_processes,
                item_theme_default,
                item_theme_grayscale,
                item_high_contrast,

                item_temp_celsius,
                item_temp_fahrenheit,

                item_interval_1s,
                item_interval_2s,
                item_interval_3s,
                item_interval_5s,

                floating_hud,
                config,
                render_state,
                menubar_cpu_scratch: Vec::with_capacity(crate::history::HISTORY_CAPACITY),
            };

            tray.update_checkmarks();
            tray
        })
    }

    /// Processes a new telemetry tick.
    ///
    /// Always updates `MetricsHistory` and the compact menu bar status item.
    /// Only rebuilds `DashboardSnapshot` and invalidates dropdown `NSView` cards
    /// when `menu_is_open` is `true` (and invalidates `FloatingHud` when `hud_is_open` is `true`).
    pub fn update_metrics(&mut self, m: SystemMetrics) {
        with_autorelease_pool(|| {
            let (redraw_dropdown, redraw_hud) =
                self.render_state.on_metrics_tick_with_hud(m, &self.config);
            self.update_status_item();
            if redraw_dropdown {
                self.refresh_visible_cards();
            }
            if redraw_hud {
                self.floating_hud.invalidate();
            }
        });
    }

    /// Updates ONLY the compact macOS menu bar status button (title + optional template mini-graph).
    pub fn update_status_item(&mut self) {
        with_autorelease_pool(|| unsafe {
            let Some(ref m) = self.render_state.latest_metrics else {
                return;
            };

            let title = m.format_title_with_config(&self.config);
            let ns_title = ns_string_auto(&title);
            let _: () = msg_send![self.status_button, setTitle: ns_title];

            if self.config.menubar.show_mini_graph {
                self.render_state
                    .history
                    .cpu_load
                    .copy_ordered_into(&mut self.menubar_cpu_scratch);
                let img = graphics::render_menubar_widget_image_with_contrast(
                    &self.menubar_cpu_scratch,
                    m.cpu_load_pct,
                    m.ram_pct() as f32,
                    self.config.high_contrast_borders,
                );
                let _: () = msg_send![self.status_button, setImage: img];
                let pos = if title.is_empty() {
                    NS_IMAGE_ONLY
                } else {
                    NS_IMAGE_LEFT
                };
                let _: () = msg_send![self.status_button, setImagePosition: pos];
            } else {
                let _: () = msg_send![self.status_button, setImage: NIL];
                let _: () = msg_send![self.status_button, setImagePosition: NS_NO_IMAGE];
            }
        });
    }

    /// Updates section `NSMenuItem` visibility, card frame heights, and marks visible cards dirty.
    fn refresh_visible_cards(&self) {
        with_autorelease_pool(|| unsafe {
            let snapshot = match self.render_state.shared_snapshot.lock() {
                Ok(g) => g.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };

            let vis = snapshot.visibility;
            for kind in CardKind::ALL {
                let idx = kind.as_tag() as usize;
                let item = self.card_items[idx];
                let view = self.card_views[idx];
                let visible = kind.is_visible(vis);
                if !item.is_null() {
                    let _: () = msg_send![item, setHidden: if visible { NO } else { YES }];
                }
                if visible && !view.is_null() {
                    graphics::update_card_frame(view, &snapshot);
                    graphics::invalidate_card_view(view);
                }
            }
        });
    }

    pub fn handle_menu_will_open(&mut self) {
        with_autorelease_pool(|| {
            let _ = self.render_state.on_menu_will_open(&self.config);
            self.update_checkmarks();
            self.refresh_visible_cards();
            let need_warmup = (self.render_state.processes_warming_up
                && self.config.sections.show_processes)
                || (self.render_state.vampires_warming_up && self.config.battery_vampire_enabled);
            if need_warmup {
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    dispatch_to_main(|| {
                        if let Some(tray_arc) = SHARED_TRAY.get() {
                            if let Ok(mut tray) = tray_arc.lock() {
                                tray.handle_process_warmup_tick();
                            }
                        }
                    });
                });
            }
        });
    }

    pub fn handle_process_warmup_tick(&mut self) {
        with_autorelease_pool(|| {
            if self.render_state.on_process_warmup_sample(&self.config) {
                self.refresh_visible_cards();
            }
        });
    }

    pub fn handle_menu_did_close(&mut self) {
        self.render_state.on_menu_did_close();
    }

    pub fn handle_config_tag(&mut self, tag: isize) {
        if !apply_config_action(&mut self.config, tag) {
            return;
        }
        self.config.save();
        SHARED_INTERVAL_SECS.store(self.config.interval_secs.max(1), Ordering::SeqCst);

        if tag == TAG_TOGGLE_HUD {
            let show = self.config.hud.enabled;
            self.render_state
                .on_hud_visibility_changed(show, &self.config);
            if show {
                self.floating_hud.show((self.config.hud.x, self.config.hud.y));
            } else {
                self.floating_hud.hide();
            }
        }

        let mut need_refresh_cards = false;
        if tag == TAG_TOGGLE_FORECAST {
            self.render_state
                .on_forecast_toggled(self.config.forecast_enabled, &self.config);
            if self.render_state.is_menu_open() {
                need_refresh_cards = true;
            } else {
                let idx = CardKind::Forecast.as_tag() as usize;
                let item = self.card_items[idx];
                if !item.is_null() {
                    unsafe {
                        let _: () = msg_send![
                            item,
                            setHidden: if self.config.forecast_enabled { NO } else { YES }
                        ];
                    }
                }
            }
        }
        if tag == TAG_TOGGLE_SILICON_DIE {
            self.render_state
                .on_silicon_die_toggled(self.config.silicon_die_enabled, &self.config);
            if self.render_state.is_menu_open() {
                need_refresh_cards = true;
            } else {
                let idx = CardKind::SiliconDie.as_tag() as usize;
                let item = self.card_items[idx];
                if !item.is_null() {
                    unsafe {
                        let _: () = msg_send![
                            item,
                            setHidden: if self.config.silicon_die_enabled { NO } else { YES }
                        ];
                    }
                }
            }
        }
        if tag == TAG_TOGGLE_BATTERY_VAMPIRE {
            self.render_state
                .on_battery_vampire_toggled(self.config.battery_vampire_enabled, &self.config);
            if self.render_state.is_menu_open() {
                need_refresh_cards = true;
            } else {
                let idx = CardKind::BatteryVampire.as_tag() as usize;
                let item = self.card_items[idx];
                if !item.is_null() {
                    unsafe {
                        let _: () = msg_send![
                            item,
                            setHidden: if self.config.battery_vampire_enabled { NO } else { YES }
                        ];
                    }
                }
            }
        }

        self.update_checkmarks();
        self.update_status_item();
        if need_refresh_cards || self.render_state.on_config_changed(&self.config) {
            self.refresh_visible_cards();
        }
        if self.render_state.is_hud_open() {
            self.floating_hud.invalidate();
        }
    }

    pub fn handle_hud_closed_by_user(&mut self) {
        if self.config.hud.enabled {
            self.config.hud.enabled = false;
            self.config.save();
        }
        self.render_state
            .on_hud_visibility_changed(false, &self.config);
        self.floating_hud.hide();
        self.update_checkmarks();
    }

    pub fn handle_hud_moved(&mut self, x: i32, y: i32) {
        if self.config.hud.x != Some(x) || self.config.hud.y != Some(y) {
            self.config.hud.x = Some(x);
            self.config.hud.y = Some(y);
            self.config.save();
        }
    }

    pub fn copy_stats_to_clipboard(&self) {
        with_autorelease_pool(|| {
            if let Some(ref m) = self.render_state.latest_metrics {
                let text = format_clipboard_telemetry_with_processes(
                    m,
                    &self.config,
                    &self.render_state.latest_processes,
                );
                unsafe {
                    let pb_cls = Class::get("NSPasteboard").expect("NSPasteboard");
                    let pb: Id = msg_send![pb_cls, generalPasteboard];
                    let _: () = msg_send![pb, clearContents];
                    let str_obj = ns_string_auto(&text);
                    let plain_text_type = ns_string_auto("public.utf8-plain-text");
                    let _: () = msg_send![pb, setString:str_obj forType:plain_text_type];
                }
            }
        });
    }

    pub fn trigger_purge(&mut self) {
        static IS_PURGING: AtomicBool = AtomicBool::new(false);
        if IS_PURGING.swap(true, Ordering::SeqCst) {
            return;
        }

        with_autorelease_pool(|| unsafe {
            set_item_title(self.item_purge, "⏳ Purging Inactive Memory...");
            let _: () = msg_send![self.item_purge, setEnabled: NO as BOOL];
        });

        std::thread::spawn(move || {
            let freed = crate::purge::purge_memory();
            // Run immediate telemetry refresh on the background thread so main thread never blocks
            let mut collector = crate::metrics::Collector::new();
            let refreshed = collector.sample(150);

            dispatch_to_main(move || {
                if let Some(tray_arc) = SHARED_TRAY.get() {
                    if let Ok(mut tray) = tray_arc.lock() {
                        tray.on_purge_finished(freed, refreshed);
                    }
                }
                IS_PURGING.store(false, Ordering::SeqCst);
            });
        });
    }

    pub fn on_purge_finished(&mut self, freed_bytes: u64, refreshed: SystemMetrics) {
        let msg = if freed_bytes > (100 * 1024 * 1024) {
            format!(
                "✓ Purged! (+{:.1} GB Free)",
                freed_bytes as f64 / 1024.0 / 1024.0 / 1024.0
            )
        } else {
            "✓ Purged! (Cache Cleared)".to_string()
        };

        with_autorelease_pool(|| unsafe {
            set_item_title(self.item_purge, &msg);
        });

        self.update_metrics(refreshed);

        // Reset menu item title after 3 seconds
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            dispatch_to_main(|| {
                if let Some(tray_arc) = SHARED_TRAY.get() {
                    if let Ok(tray) = tray_arc.lock() {
                        unsafe {
                            set_item_title(tray.item_purge, "🧹 Purge Inactive Memory");
                            let _: () = msg_send![tray.item_purge, setEnabled: YES as BOOL];
                        }
                    }
                }
            });
        });
    }

    fn update_checkmarks(&self) {
        unsafe {
            // Style checkmarks
            set_check(self.item_style_compact, self.config.style == DisplayStyle::Compact);
            set_check(self.item_style_icons, self.config.style == DisplayStyle::WithIcons);
            set_check(self.item_style_minimal, self.config.style == DisplayStyle::Minimal);
            set_check(self.item_style_detailed, self.config.style == DisplayStyle::Detailed);

            // Menu bar metrics checkmarks
            let mb = self.config.menubar;
            set_check(self.item_mb_mini_graph, mb.show_mini_graph);
            set_check(self.item_mb_temp, mb.show_temp);
            set_check(self.item_mb_cpu_load, mb.show_cpu_load);
            set_check(self.item_mb_ram, mb.show_ram);
            set_check(self.item_mb_swap, mb.show_swap);
            set_check(self.item_mb_power, mb.show_power);

            // Dropdown sections checkmarks
            let sec = self.config.sections;
            set_check(self.item_sec_charts, sec.show_charts);
            set_check(self.item_sec_per_core, sec.show_per_core);
            set_check(self.item_sec_thermals, sec.show_thermals);
            set_check(self.item_sec_memory, sec.show_memory);
            set_check(self.item_sec_activity, sec.show_activity);
            set_check(self.item_sec_processes, sec.show_processes);

            // Styles checkmarks
            set_check(
                self.item_theme_default,
                self.config.theme_style == crate::config::ThemeStyle::Default,
            );
            set_check(
                self.item_theme_grayscale,
                self.config.theme_style == crate::config::ThemeStyle::Grayscale,
            );
            set_check(self.item_high_contrast, self.config.high_contrast_borders);

            // HUD, Forecast, Silicon Die, Battery Vampire & Launch at login checkmarks
            set_check(self.item_toggle_hud, self.config.hud.enabled);
            set_check(self.item_toggle_forecast, self.config.forecast_enabled);
            set_check(self.item_toggle_silicon_die, self.config.silicon_die_enabled);
            set_check(
                self.item_toggle_battery_vampire,
                self.config.battery_vampire_enabled,
            );

            // Temperature unit checkmarks
            set_check(self.item_temp_celsius, self.config.temp_unit == TempUnit::Celsius);
            set_check(
                self.item_temp_fahrenheit,
                self.config.temp_unit == TempUnit::Fahrenheit,
            );

            // Interval checkmarks
            let inv = self.config.interval_secs;
            set_check(self.item_interval_1s, inv == 1);
            set_check(self.item_interval_2s, inv == 2);
            set_check(self.item_interval_3s, inv == 3);
            set_check(self.item_interval_5s, inv == 5);

            // Launch at login checkmark
            set_check(self.item_launch_at_login, crate::autostart::is_enabled());
        }
    }

    pub fn trigger_export_report(&mut self) {
        let snap = self.render_state.build_report_snapshot(&self.config);
        let path = report::default_report_path();
        match report::export_html_report(&snap, &path) {
            Ok(saved) => {
                report::open_in_browser(&saved);
                let msg = if saved.to_string_lossy().contains("/Desktop/") {
                    "✓ Saved Report to Desktop"
                } else {
                    "✓ Saved HTML Report"
                };
                with_autorelease_pool(|| unsafe {
                    set_item_title(self.item_export_report, msg);
                });
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    dispatch_to_main(|| {
                        if let Some(tray_arc) = SHARED_TRAY.get() {
                            if let Ok(tray) = tray_arc.lock() {
                                unsafe {
                                    set_item_title(
                                        tray.item_export_report,
                                        "📊 Export HTML Diagnostic Report",
                                    );
                                }
                            }
                        }
                    });
                });
            }
            Err(e) => eprintln!("Failed to export HTML report: {e}"),
        }
    }

    pub fn toggle_launch_at_login(&mut self) {
        if let Err(e) = crate::autostart::toggle() {
            eprintln!("Failed to toggle launch at login: {e}");
        }
        self.update_checkmarks();
    }
}

// ============================================================================
// AppKit Menu Construction & Delegate Helpers
// ============================================================================

unsafe fn set_check(item: Id, checked: bool) {
    let state: isize = if checked { 1 } else { 0 };
    unsafe {
        let _: () = msg_send![item, setState: state];
    }
}

unsafe fn set_item_title(item: Id, text: &str) {
    unsafe {
        let title = ns_string_auto(text);
        let _: () = msg_send![item, setTitle: title];
    }
}

unsafe fn add_separator(menu: Id) {
    unsafe {
        let item_cls = Class::get("NSMenuItem").expect("NSMenuItem");
        let sep: Id = msg_send![item_cls, separatorItem];
        let _: () = msg_send![menu, addItem: sep];
    }
}

unsafe fn add_card_item(menu: Id, view: Id, hidden: bool) -> Id {
    unsafe {
        let item_cls = Class::get("NSMenuItem").expect("NSMenuItem");
        let item: Id = msg_send![item_cls, alloc];
        let empty = ns_string_auto("");
        let item: Id = msg_send![item, initWithTitle:empty action:NIL keyEquivalent:empty];
        let item: Id = msg_send![item, autorelease];
        let _: () = msg_send![item, setView: view];
        let _: () = msg_send![item, setHidden: if hidden { YES } else { NO }];
        let _: () = msg_send![menu, addItem: item];
        item
    }
}

unsafe fn add_submenu(parent_menu: Id, title: &str) -> Id {
    unsafe {
        let item_cls = Class::get("NSMenuItem").expect("NSMenuItem");
        let menu_cls = Class::get("NSMenu").expect("NSMenu");

        let parent_item: Id = msg_send![item_cls, alloc];
        let ns_t = ns_string_auto(title);
        let empty = ns_string_auto("");
        let parent_item: Id =
            msg_send![parent_item, initWithTitle:ns_t action:NIL keyEquivalent:empty];
        let parent_item: Id = msg_send![parent_item, autorelease];

        let submenu: Id = msg_send![menu_cls, alloc];
        let submenu: Id = msg_send![submenu, init];
        let submenu: Id = msg_send![submenu, autorelease];
        let _: () = msg_send![submenu, setAutoenablesItems: NO as BOOL];

        let _: () = msg_send![parent_item, setSubmenu: submenu];
        let _: () = msg_send![parent_menu, addItem: parent_item];
        submenu
    }
}

unsafe fn add_action_item(menu: Id, handler: Id, title: &str, tag: isize) -> Id {
    unsafe {
        let item_cls = Class::get("NSMenuItem").expect("NSMenuItem");
        let item: Id = msg_send![item_cls, alloc];
        let empty = ns_string_auto("");
        let ns_t = ns_string_auto(title);
        let item: Id = msg_send![
            item,
            initWithTitle: ns_t
            action: sel!(menuAction:)
            keyEquivalent: empty
        ];
        let item: Id = msg_send![item, autorelease];
        let _: () = msg_send![item, setTarget: handler];
        let _: () = msg_send![item, setTag: tag];
        let _: () = msg_send![item, setEnabled: YES as BOOL];
        let _: () = msg_send![menu, addItem: item];
        item
    }
}

fn register_action_handler_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let superclass = Class::get("NSObject").expect("NSObject class");
        let mut decl = ClassDecl::new("MacMonActionHandler", superclass)
            .expect("register MacMonActionHandler");
        unsafe {
            decl.add_method(
                sel!(menuAction:),
                on_menu_action as extern "C" fn(&Object, Sel, Id),
            );
            decl.add_method(
                sel!(menuWillOpen:),
                on_menu_will_open as extern "C" fn(&Object, Sel, Id),
            );
            decl.add_method(
                sel!(menuDidClose:),
                on_menu_did_close as extern "C" fn(&Object, Sel, Id),
            );
        }
        decl.register();
    });
}

fn on_hud_closed_from_panel() {
    dispatch_to_main(|| {
        if let Some(tray_arc) = SHARED_TRAY.get() {
            if let Ok(mut tray) = tray_arc.lock() {
                tray.handle_hud_closed_by_user();
            }
        }
    });
}

fn on_hud_moved_from_panel(x: i32, y: i32) {
    dispatch_to_main(move || {
        if let Some(tray_arc) = SHARED_TRAY.get() {
            if let Ok(mut tray) = tray_arc.lock() {
                tray.handle_hud_moved(x, y);
            }
        }
    });
}

extern "C" fn on_menu_action(_this: &Object, _cmd: Sel, sender: Id) {
    with_autorelease_pool(|| unsafe {
        let tag: isize = msg_send![sender, tag];
        if let Some(tray_arc) = SHARED_TRAY.get() {
            if let Ok(mut tray) = tray_arc.lock() {
                match tag {
                    TAG_COPY_STATS => tray.copy_stats_to_clipboard(),
                    TAG_EXPORT_REPORT => tray.trigger_export_report(),
                    TAG_PURGE_MEMORY => tray.trigger_purge(),
                    TAG_LAUNCH_AT_LOGIN => tray.toggle_launch_at_login(),
                    other => tray.handle_config_tag(other),
                }
            }
        }
    });
}

extern "C" fn on_menu_will_open(_this: &Object, _cmd: Sel, opening_menu: Id) {
    with_autorelease_pool(|| {
        if let Some(tray_arc) = SHARED_TRAY.get() {
            if let Ok(mut tray) = tray_arc.lock() {
                if opening_menu == tray.menu {
                    tray.handle_menu_will_open();
                }
            }
        }
    });
}

extern "C" fn on_menu_did_close(_this: &Object, _cmd: Sel, closing_menu: Id) {
    with_autorelease_pool(|| {
        if let Some(tray_arc) = SHARED_TRAY.get() {
            if let Ok(mut tray) = tray_arc.lock() {
                if closing_menu == tray.menu {
                    tray.handle_menu_did_close();
                }
            }
        }
    });
}

/// Ensures that the macOS application icon is cleanly recognized and registered with NSApplication.
pub fn setup_app_icon() -> bool {
    with_autorelease_pool(|| unsafe {
        let app_cls = match Class::get("NSApplication") {
            Some(cls) => cls,
            None => return false,
        };
        let app: Id = msg_send![app_cls, sharedApplication];

        let image_cls = match Class::get("NSImage") {
            Some(cls) => cls,
            None => return false,
        };

        let icon_name = ns_string_auto("AppIcon");
        let mut icon: Id = msg_send![image_cls, imageNamed: icon_name];

        if icon == NIL {
            // Try loading from main bundle resources
            if let Some(bundle_cls) = Class::get("NSBundle") {
                let bundle: Id = msg_send![bundle_cls, mainBundle];
                let ext = ns_string_auto("icns");
                let path: Id = msg_send![bundle, pathForResource: icon_name ofType: ext];
                if path != NIL {
                    let alloc_img: Id = msg_send![image_cls, alloc];
                    let loaded: Id = msg_send![alloc_img, initWithContentsOfFile: path];
                    if loaded != NIL {
                        icon = msg_send![loaded, autorelease];
                    }
                }
            }
        }

        if icon == NIL {
            // Fallback for executable directory relative to bundle: ../Resources/AppIcon.icns
            let in_bundle = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("../Resources/AppIcon.icns")))
                .filter(|p| p.exists())
                .and_then(|p| p.to_str().map(|s| s.to_string()));

            if let Some(path_str) = in_bundle {
                let ns_path = ns_string_auto(&path_str);
                let alloc_img: Id = msg_send![image_cls, alloc];
                let loaded: Id = msg_send![alloc_img, initWithContentsOfFile: ns_path];
                if loaded != NIL {
                    icon = msg_send![loaded, autorelease];
                }
            }
        }

        if icon == NIL {
            // Fallback for dev / cargo run from workspace
            for candidate in ["resources/AppIcon.icns", "AppIcon.icns"] {
                if std::path::Path::new(candidate).exists() {
                    let path_str = ns_string_auto(candidate);
                    let alloc_img: Id = msg_send![image_cls, alloc];
                    let loaded: Id = msg_send![alloc_img, initWithContentsOfFile: path_str];
                    if loaded != NIL {
                        icon = msg_send![loaded, autorelease];
                        break;
                    }
                }
            }
        }

        if icon != NIL {
            let _: () = msg_send![app, setApplicationIconImage: icon];
            true
        } else {
            false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{CoreInfo, SensorCategory, ThermalSensor, VmDetails};
    use std::collections::HashSet;

    fn sample_rich_metrics() -> SystemMetrics {
        SystemMetrics {
            chip_name: Some("Apple M4".into()),
            mac_model: Some("Mac16,12".into()),
            uptime_secs: Some(2 * 86_400 + 4 * 3_600 + 15 * 60),
            cpu_temp: Some(46.5),
            cpu_temp_max: Some(54.0),
            gpu_temp: Some(41.2),
            p_cluster_temp: Some(50.5),
            e_cluster_temp: Some(42.5),
            soc_temp: Some(39.0),
            battery_temp: Some(30.5),
            nand_temp: Some(35.0),
            thermal_sensors: vec![
                ThermalSensor {
                    name: "CPU P-Cluster".into(),
                    raw_key: "Tp05".into(),
                    category: SensorCategory::CpuPCluster,
                    temp_c: 50.5,
                },
                ThermalSensor {
                    name: "CPU E-Cluster".into(),
                    raw_key: "Te05".into(),
                    category: SensorCategory::CpuECluster,
                    temp_c: 42.5,
                },
                ThermalSensor {
                    name: "GPU".into(),
                    raw_key: "Tg05".into(),
                    category: SensorCategory::Gpu,
                    temp_c: 41.2,
                },
                ThermalSensor {
                    name: "Battery".into(),
                    raw_key: "TB0T".into(),
                    category: SensorCategory::Battery,
                    temp_c: 30.5,
                },
            ],
            cpu_load_pct: 32.5,
            tiers: vec![
                TierInfo {
                    label: "E".into(),
                    freq_mhz: 2400,
                    load_pct: 22.0,
                    cores: vec![
                        CoreInfo {
                            label: "E0".into(),
                            die_id: 0,
                            core_id: 0,
                            tier: "E".into(),
                            freq_mhz: 2400,
                            load_pct: 25.0,
                            scaled_pct: 20.0,
                        },
                        CoreInfo {
                            label: "E1".into(),
                            die_id: 0,
                            core_id: 1,
                            tier: "E".into(),
                            freq_mhz: 2100,
                            load_pct: 19.0,
                            scaled_pct: 15.0,
                        },
                    ],
                },
                TierInfo {
                    label: "P".into(),
                    freq_mhz: 4050,
                    load_pct: 48.0,
                    cores: vec![
                        CoreInfo {
                            label: "P0".into(),
                            die_id: 0,
                            core_id: 0,
                            tier: "P".into(),
                            freq_mhz: 4050,
                            load_pct: 55.0,
                            scaled_pct: 48.0,
                        },
                        CoreInfo {
                            label: "P1".into(),
                            die_id: 0,
                            core_id: 1,
                            tier: "P".into(),
                            freq_mhz: 3800,
                            load_pct: 41.0,
                            scaled_pct: 35.0,
                        },
                    ],
                },
            ],
            gpu_load_pct: 18.5,
            gpu_freq_mhz: 1120,
            gpu_scaled_pct: 14.0,
            cpu_power_w: 3.6,
            gpu_power_w: 1.4,
            ane_power_w: 0.2,
            ram_power_w: 1.1,
            soc_power_w: 6.5,
            sys_power_w: 11.0,
            dc_in_power_w: Some(28.0),
            fans: vec![],
            battery_percent: Some(88),
            battery_charging: Some(true),
            battery_plugged: Some(true),
            battery_details: None,
            sleep_stats: Some(crate::vampire::PmsetSleepStats {
                sleep_count: 18,
                dark_wake_count: 11,
                user_wake_count: 7,
            }),
            ram_used_bytes: 9 * 1024 * 1024 * 1024,
            ram_total_bytes: 16 * 1024 * 1024 * 1024,
            swap_used_bytes: 128 * 1024 * 1024,
            swap_total_bytes: 2 * 1024 * 1024 * 1024,
            memory_pressure_pct: Some(24),
            vm_details: Some(VmDetails {
                wired_bytes: 3 * 1024 * 1024 * 1024,
                active_bytes: 5 * 1024 * 1024 * 1024,
                compressed_bytes: 1 * 1024 * 1024 * 1024,
                free_bytes: 7 * 1024 * 1024 * 1024,
                inactive_bytes: 512 * 1024 * 1024,
                purgeable_bytes: 256 * 1024 * 1024,
            }),
            disk_read_bytes_per_sec: Some(12 * 1024 * 1024),
            disk_write_bytes_per_sec: Some(4 * 1024 * 1024),
            net_in_bytes_per_sec: Some(2 * 1024 * 1024),
            net_out_bytes_per_sec: Some(512 * 1024),
            gpu_mem_in_use_bytes: Some(1024 * 1024 * 1024),
            gpu_mem_alloc_bytes: Some(2 * 1024 * 1024 * 1024),
        }
    }

    // ---- Preserved v0.1.0 Unit Tests ----

    #[test]
    fn test_setup_app_icon() {
        let loaded = setup_app_icon();
        assert!(loaded, "Application icon should be cleanly recognized and loaded");
    }

    #[test]
    fn test_render_bar() {
        assert_eq!(render_bar(0.0, 8), "[□□□□□□□□]");
        assert_eq!(render_bar(12.5, 8), "[■□□□□□□□]");
        assert_eq!(render_bar(25.0, 8), "[■■□□□□□□]");
        assert_eq!(render_bar(50.0, 8), "[■■■■□□□□]");
        assert_eq!(render_bar(75.0, 8), "[■■■■■■□□]");
        assert_eq!(render_bar(100.0, 8), "[■■■■■■■■]");
        assert_eq!(render_bar(-10.0, 8), "[□□□□□□□□]");
        assert_eq!(render_bar(150.0, 8), "[■■■■■■■■]");
    }

    #[test]
    fn test_action_tags() {
        assert_ne!(TAG_COPY_STATS, TAG_PURGE_MEMORY);
        assert_ne!(TAG_PURGE_MEMORY, TAG_LAUNCH_AT_LOGIN);
        assert_eq!(TAG_STYLE_COMPACT, 101);
        assert_eq!(TAG_INTERVAL_2S, 202);
    }

    #[test]
    fn test_menu_formatters() {
        let m = SystemMetrics {
            chip_name: Some("Apple M4".into()),
            mac_model: Some("Mac16,12".into()),
            cpu_temp: Some(44.5),
            gpu_temp: Some(40.2),
            cpu_load_pct: 35.0,
            tiers: vec![
                TierInfo {
                    label: "P".into(),
                    freq_mhz: 3800,
                    load_pct: 42.0,
                    cores: vec![],
                },
                TierInfo {
                    label: "E".into(),
                    freq_mhz: 2400,
                    load_pct: 18.0,
                    cores: vec![],
                },
            ],
            cpu_power_w: 4.5,
            gpu_power_w: 1.2,
            ane_power_w: 0.0,
            soc_power_w: 6.8,
            ram_used_bytes: 8 * 1024 * 1024 * 1024,
            ram_total_bytes: 16 * 1024 * 1024 * 1024,
            memory_pressure_pct: Some(25),
            fans: vec![FanInfo {
                name: "Fan 1".into(),
                rpm: 1250,
                max_rpm: Some(4500),
            }],
            battery_percent: Some(85),
            battery_charging: Some(true),
            battery_plugged: Some(true),
            dc_in_power_w: Some(65.0),
            disk_read_bytes_per_sec: Some(1024 * 1024 * 12),
            disk_write_bytes_per_sec: Some(1024 * 1024 * 2),
            net_in_bytes_per_sec: Some(1024 * 512),
            net_out_bytes_per_sec: Some(1024 * 128),
            ..Default::default()
        };

        let hdr = format_header(m.chip_name.as_deref(), m.mac_model.as_deref());
        assert_eq!(hdr, " Apple M4 (Mac16,12)");

        let cpu_t = format_cpu_temp(m.cpu_temp);
        assert!(cpu_t.contains("44.5 °C"));

        let gpu_t = format_gpu_temp(m.gpu_temp);
        assert!(gpu_t.contains("40.2 °C"));

        let load = format_cpu_load(m.cpu_load_pct);
        assert!(load.contains("[■■■□□□□□]"));
        assert!(load.contains("35.0%"));

        let tiers = format_cpu_tiers(&m.tiers);
        assert!(tiers.contains("P-Cores: 42.0% @ 3.80 GHz"));
        assert!(tiers.contains("E-Cores: 18.0% @ 2.40 GHz"));

        let ram = format_ram(&m);
        assert!(ram.contains("[■■■■□□□□]"));
        assert!(ram.contains("8.00 GB / 16.00 GB"));

        let pressure = format_pressure(&m);
        assert!(pressure.contains("25% (Normal)"));

        let fans = format_fans(&m.fans);
        assert!(fans.contains("Fan 1: 1250 RPM (max 4500)"));

        let batt = format_battery(&m);
        assert!(batt.contains("85% (Charging • 65.0 W)"));

        let disk = format_disk(&m);
        assert!(disk.contains("Disk I/O:        R: 12.0 MB/s | W: 2.0 MB/s"));

        let net = format_network(&m);
        assert!(net.contains("Network:         ↓ 512 KB/s | ↑ 128 KB/s"));
    }

    #[test]
    fn test_menu_formatters_empty_fallback() {
        let empty = SystemMetrics::default();

        let hdr = format_header(None, None);
        assert_eq!(hdr, " Mac System Monitor");

        let cpu_t = format_cpu_temp(None);
        assert_eq!(cpu_t, "  CPU Temp:        --");

        let gpu_t = format_gpu_temp(None);
        assert_eq!(gpu_t, "  GPU Temp:        N/A");

        let fans = format_fans(&[]);
        assert_eq!(fans, "  Fans:            Fanless / Silent (0 RPM)");

        let batt = format_battery(&empty);
        assert_eq!(batt, "  Power Source:    AC Power (Desktop)");
    }

    // ---- New v2.0.0 Unit Tests ----

    #[test]
    fn test_v2_action_tags_all_unique() {
        let tags = [
            TAG_STYLE_COMPACT,
            TAG_STYLE_ICONS,
            TAG_STYLE_MINIMAL,
            TAG_STYLE_DETAILED,
            TAG_INTERVAL_1S,
            TAG_INTERVAL_2S,
            TAG_INTERVAL_3S,
            TAG_INTERVAL_5S,
            TAG_COPY_STATS,
            TAG_PURGE_MEMORY,
            TAG_LAUNCH_AT_LOGIN,
            TAG_TOGGLE_HUD,
            TAG_TOGGLE_FORECAST,
            TAG_EXPORT_REPORT,
            TAG_TOGGLE_SILICON_DIE,
            TAG_TOGGLE_BATTERY_VAMPIRE,
            TAG_MB_MINI_GRAPH,
            TAG_MB_TEMP,
            TAG_MB_CPU_LOAD,
            TAG_MB_RAM,
            TAG_MB_SWAP,
            TAG_MB_POWER,
            TAG_SEC_CHARTS,
            TAG_SEC_PER_CORE,
            TAG_SEC_THERMALS,
            TAG_SEC_MEMORY,
            TAG_SEC_ACTIVITY,
            TAG_SEC_PROCESSES,
            TAG_HIGH_CONTRAST,
            TAG_TEMP_CELSIUS,
            TAG_TEMP_FAHRENHEIT,
            TAG_THEME_DEFAULT,
            TAG_THEME_GRAYSCALE,
        ];
        let set: HashSet<isize> = tags.iter().copied().collect();
        assert_eq!(set.len(), tags.len(), "All menu action tags must be unique");
    }

    #[test]
    fn test_apply_config_action_toggles() {
        let mut cfg = AppConfig::default();

        assert!(apply_config_action(&mut cfg, TAG_STYLE_DETAILED));
        assert_eq!(cfg.style, DisplayStyle::Detailed);

        assert!(apply_config_action(&mut cfg, TAG_INTERVAL_5S));
        assert_eq!(cfg.interval_secs, 5);

        assert!(apply_config_action(&mut cfg, TAG_TEMP_FAHRENHEIT));
        assert_eq!(cfg.temp_unit, TempUnit::Fahrenheit);
        assert!(apply_config_action(&mut cfg, TAG_TEMP_CELSIUS));
        assert_eq!(cfg.temp_unit, TempUnit::Celsius);

        // Menu bar toggles (temperature-only by default)
        assert!(!cfg.menubar.show_mini_graph);
        assert!(apply_config_action(&mut cfg, TAG_MB_MINI_GRAPH));
        assert!(cfg.menubar.show_mini_graph);

        assert!(!cfg.menubar.show_power);
        assert!(apply_config_action(&mut cfg, TAG_MB_POWER));
        assert!(cfg.menubar.show_power);

        assert!(cfg.menubar.show_temp);
        assert!(apply_config_action(&mut cfg, TAG_MB_TEMP));
        assert!(!cfg.menubar.show_temp);
        assert!(!cfg.menubar.show_cpu_load);
        assert!(apply_config_action(&mut cfg, TAG_MB_CPU_LOAD));
        assert!(cfg.menubar.show_cpu_load);
        assert!(!cfg.menubar.show_ram);
        assert!(apply_config_action(&mut cfg, TAG_MB_RAM));
        assert!(cfg.menubar.show_ram);
        assert!(!cfg.menubar.show_swap);
        assert!(apply_config_action(&mut cfg, TAG_MB_SWAP));
        assert!(cfg.menubar.show_swap);

        // Dropdown section toggles
        assert!(apply_config_action(&mut cfg, TAG_SEC_CHARTS));
        assert!(!cfg.sections.show_charts);
        assert!(apply_config_action(&mut cfg, TAG_SEC_PER_CORE));
        assert!(!cfg.sections.show_per_core);
        assert!(apply_config_action(&mut cfg, TAG_SEC_THERMALS));
        assert!(!cfg.sections.show_thermals);
        assert!(apply_config_action(&mut cfg, TAG_SEC_MEMORY));
        assert!(!cfg.sections.show_memory);
        assert!(apply_config_action(&mut cfg, TAG_SEC_ACTIVITY));
        assert!(!cfg.sections.show_activity);
        assert!(apply_config_action(&mut cfg, TAG_SEC_PROCESSES));
        assert!(!cfg.sections.show_processes);

        // High Contrast Borders toggle (defaults to true)
        assert!(cfg.high_contrast_borders);
        assert!(apply_config_action(&mut cfg, TAG_HIGH_CONTRAST));
        assert!(!cfg.high_contrast_borders);
        assert!(apply_config_action(&mut cfg, TAG_HIGH_CONTRAST));
        assert!(cfg.high_contrast_borders);

        // Theme Styles toggle (defaults to Default)
        assert_eq!(cfg.theme_style, crate::config::ThemeStyle::Default);
        assert!(apply_config_action(&mut cfg, TAG_THEME_GRAYSCALE));
        assert_eq!(cfg.theme_style, crate::config::ThemeStyle::Grayscale);
        assert!(apply_config_action(&mut cfg, TAG_THEME_DEFAULT));
        assert_eq!(cfg.theme_style, crate::config::ThemeStyle::Default);

        // Floating HUD toggle
        assert!(!cfg.hud.enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_HUD));
        assert!(cfg.hud.enabled);

        // 5-Min Forecast toggle (defaults to true)
        assert!(cfg.forecast_enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_FORECAST));
        assert!(!cfg.forecast_enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_FORECAST));
        assert!(cfg.forecast_enabled);

        // Silicon Die & Radar toggle (defaults to true)
        assert!(cfg.silicon_die_enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_SILICON_DIE));
        assert!(!cfg.silicon_die_enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_SILICON_DIE));
        assert!(cfg.silicon_die_enabled);

        // Battery Vampire & Wakeups toggle (defaults to true)
        assert!(cfg.battery_vampire_enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_BATTERY_VAMPIRE));
        assert!(!cfg.battery_vampire_enabled);
        assert!(apply_config_action(&mut cfg, TAG_TOGGLE_BATTERY_VAMPIRE));
        assert!(cfg.battery_vampire_enabled);

        // Unknown tag ignored
        assert!(!apply_config_action(&mut cfg, 9999));
    }

    #[test]
    fn test_dashboard_snapshot_adapter_mapping() {
        let m = sample_rich_metrics();
        let mut hist = MetricsHistory::new();
        hist.push(&m);
        hist.push(&m);

        let mut cfg = AppConfig::default();
        cfg.temp_unit = TempUnit::Fahrenheit;
        cfg.sections.show_per_core = false;

        let snap = build_dashboard_snapshot(&m, &hist, &cfg);
        assert_eq!(snap.app_version, "2.0.0");
        assert_eq!(snap.chip_name, "Apple M4");
        assert_eq!(snap.mac_model.as_deref(), Some("Mac16,12"));
        assert_eq!(snap.uptime_secs, m.uptime_secs);
        assert_eq!(snap.cores.len(), 4);
        assert_eq!(snap.cores[0].label, "E0");
        assert_eq!(snap.cores[2].label, "P0");
        assert_eq!(snap.gpu_freq_mhz, 1120);
        assert!((snap.gpu_load_pct - 18.5).abs() < 0.01);
        assert_eq!(snap.sensors.len(), 4);
        assert_eq!(snap.cpu_temp_c, Some(46.5));
        assert_eq!(snap.cpu_temp_peak_c, Some(54.0));
        assert_eq!(snap.temp_scale, TempScale::Fahrenheit);
        assert!(!snap.visibility.show_per_core);
        assert!(snap.visibility.show_charts);
        assert!(snap.visibility.show_forecast);
        assert!(snap.visibility.show_silicon_die);
        assert!(snap.visibility.show_battery_vampire);
        assert!(snap.high_contrast_borders);
        assert_eq!(snap.theme_style, graphics::ThemeStyle::Default);
        cfg.high_contrast_borders = false;
        cfg.theme_style = crate::config::ThemeStyle::Grayscale;
        cfg.forecast_enabled = false;
        cfg.silicon_die_enabled = false;
        cfg.battery_vampire_enabled = false;
        let snap_std = build_dashboard_snapshot(&m, &hist, &cfg);
        assert!(!snap_std.high_contrast_borders);
        assert_eq!(snap_std.theme_style, graphics::ThemeStyle::Grayscale);
        assert!(!snap_std.visibility.show_forecast);
        assert!(!snap_std.visibility.show_silicon_die);
        assert!(!snap_std.visibility.show_battery_vampire);
        assert_eq!(snap.history.cpu_load.len(), 2);
        assert_eq!(snap.history.cpu_temp_c.len(), 2);
        assert_eq!(snap.memory.pressure_pct, Some(24));
        assert!((snap.memory.wired_gb - 3.0).abs() < 0.01);
        assert!((snap.memory.gpu_vram_in_use_gb.unwrap() - 1.0).abs() < 0.01);
        assert!((snap.memory.gpu_vram_alloc_gb.unwrap() - 2.0).abs() < 0.01);
        assert_eq!(snap.activity.battery_percent, Some(88));
        assert!(snap.activity.battery_charging);
    }

    #[test]
    fn test_lazy_rendering_skips_dropdown_redraws_when_closed() {
        let cfg = AppConfig::default();
        let mut state = LazyRenderState::new(&cfg);
        assert!(!state.is_menu_open());
        assert_eq!(state.dropdown_redraws(), 0);

        // 40 telemetry ticks while menu is CLOSED -> ZERO dropdown snapshot rebuilds or redraws!
        for i in 0..40u32 {
            let mut m = sample_rich_metrics();
            m.cpu_load_pct = 10.0 + i as f32;
            let did_redraw = state.on_metrics_tick(m, &cfg);
            assert!(
                !did_redraw,
                "tick {} should NOT trigger dropdown redraw while menu is closed",
                i
            );
        }

        assert_eq!(state.history.len(), 40);
        assert_eq!(state.dropdown_redraws(), 0);
        // Snapshot still holds default empty history because we never rebuilt it while closed
        assert!(state.shared_snapshot.lock().unwrap().history.cpu_load.is_empty());

        // Menu opens -> immediately pushes fresh snapshot with all 40 samples!
        assert!(state.on_menu_will_open(&cfg));
        assert!(state.is_menu_open());
        assert_eq!(state.dropdown_redraws(), 1);
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert_eq!(snap.history.cpu_load.len(), 40);
            assert!((snap.cpu_load_pct - 49.0).abs() < 0.01);
        }

        // Tick while menu is OPEN -> animates live!
        let mut live = sample_rich_metrics();
        live.cpu_load_pct = 72.0;
        assert!(state.on_metrics_tick(live, &cfg));
        assert_eq!(state.dropdown_redraws(), 2);
        assert_eq!(state.shared_snapshot.lock().unwrap().history.cpu_load.len(), 41);

        // Menu closes -> subsequent ticks again cause ZERO dropdown redraws!
        state.on_menu_did_close();
        assert!(!state.is_menu_open());
        for _ in 0..10 {
            assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        }
        assert_eq!(state.dropdown_redraws(), 2);
        assert_eq!(state.history.len(), 51);
    }

    #[test]
    fn test_clipboard_telemetry_formatting_celsius_and_fahrenheit() {
        let m = sample_rich_metrics();

        let cfg_c = AppConfig::default();
        let text_c = format_clipboard_telemetry(&m, &cfg_c);
        assert!(text_c.contains("--- MacMon v2.0.0 Telemetry ---"));
        assert!(text_c.contains("Hardware: Apple M4"));
        assert!(text_c.contains("Uptime: 2d 4h 15m"));
        assert!(text_c.contains("CPU Temp: 46.5 °C (Peak 54.0 °C)"));
        assert!(text_c.contains("CPU P-Cluster: 50.5 °C"));
        assert!(text_c.contains("E0: 25% @ 2.40 GHz"));
        assert!(text_c.contains("P0: 55% @ 4.05 GHz"));
        assert!(text_c.contains("GPU: 18.5% @ 1.12 GHz | VRAM: 1.00 GB in use / 2.00 GB alloc"));
        assert!(text_c.contains("RAM: 9.00 GB / 16.00 GB"));
        assert!(text_c.contains("Mach VM: Wired 3.00 GB"));

        let mut cfg_f = AppConfig::default();
        cfg_f.temp_unit = TempUnit::Fahrenheit;
        let text_f = format_clipboard_telemetry(&m, &cfg_f);
        assert!(text_f.contains("°F"));
        assert!(text_f.contains("115.7 °F")); // 46.5 * 9/5 + 32 = 115.7
        assert!(text_f.contains("129.2 °F")); // 54.0 * 9/5 + 32 = 129.2
        assert!(!text_f.contains("°C"));
    }

    #[test]
    fn test_lazy_process_sampling_and_hud_redraw_isolation() {
        let mut cfg = AppConfig::default();
        let mut state = LazyRenderState::new(&cfg);

        // 1. Both menu and HUD closed -> 0 process syscalls, 0 dropdown redraws, 0 HUD redraws
        for _ in 0..5 {
            let (dd, hud) = state.on_metrics_tick_with_hud(sample_rich_metrics(), &cfg);
            assert!(!dd && !hud);
        }
        assert_eq!(state.process_samples(), 0);
        assert_eq!(state.dropdown_redraws(), 0);
        assert_eq!(state.hud_redraws(), 0);

        // 2. Pin Floating HUD while menu remains closed -> HUD redraws on ticks, ZERO dropdown/process work!
        cfg.hud.enabled = true;
        state.on_hud_visibility_changed(true, &cfg);
        assert_eq!(state.hud_redraws(), 1);
        for _ in 0..4 {
            let (dd, hud) = state.on_metrics_tick_with_hud(sample_rich_metrics(), &cfg);
            assert!(!dd);
            assert!(hud);
        }
        assert_eq!(state.process_samples(), 0);
        assert_eq!(state.dropdown_redraws(), 0);
        assert_eq!(state.hud_redraws(), 5);

        // 3. Open menu -> lazy process sampling activates; close menu -> sampler clears!
        assert!(state.on_menu_will_open(&cfg));
        assert_eq!(state.process_samples(), 1);
        assert!(!state.process_sampler.is_cold());
        state.on_menu_did_close();
        assert!(state.process_sampler.is_cold());
    }

    #[test]
    fn test_forecast_engine_lazy_and_disabled_zero_work() {
        let mut cfg = AppConfig::default();
        cfg.forecast_enabled = false;
        let mut state = LazyRenderState::new(&cfg);

        // 1. Disabled -> 20 ticks produce ZERO forecast samples and keep snapshot disabled
        for i in 0..20u32 {
            let mut m = sample_rich_metrics();
            m.cpu_load_pct = 20.0 + i as f32;
            let did_redraw = state.on_metrics_tick(m, &cfg);
            assert!(!did_redraw);
        }
        assert_eq!(state.forecast_samples(), 0);
        assert!(state.last_forecast_tick.is_none());
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(!snap.visibility.show_forecast);
            assert!(!snap.forecast.enabled);
        }

        // Opening menu while disabled still keeps forecast hidden & uncomputed
        assert!(state.on_menu_will_open(&cfg));
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(!snap.visibility.show_forecast);
            assert!(!snap.forecast.enabled);
            assert!(snap.forecast.cpu_timeline.future_predicted.is_empty());
        }
        state.on_menu_did_close();

        // 2. Toggle ON -> resets cleanly, seeds 1 initial sample from latest_metrics,
        //    and subsequent ticks accumulate samples while keeping report sync lazy while closed.
        let redraws_before_enable = state.dropdown_redraws();
        cfg.forecast_enabled = true;
        state.on_forecast_toggled(true, &cfg);
        assert_eq!(state.forecast_samples(), 1);
        assert_eq!(state.dropdown_redraws(), redraws_before_enable);
        assert!(
            !state.shared_snapshot.lock().unwrap().forecast.enabled,
            "forecast report must remain lazy while menu is closed"
        );

        for i in 0..5u32 {
            let mut m = sample_rich_metrics();
            m.cpu_load_pct = 35.0 + i as f32 * 2.0;
            m.cpu_temp = Some(48.0 + i as f32 * 0.5);
            assert!(!state.on_metrics_tick(m, &cfg));
        }
        assert_eq!(state.forecast_samples(), 6);
        assert_eq!(state.dropdown_redraws(), redraws_before_enable);

        // Opening menu populates snap.forecast lazily with valid predictions!
        assert!(state.on_menu_will_open(&cfg));
        assert_eq!(state.dropdown_redraws(), redraws_before_enable + 1);
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(snap.visibility.show_forecast);
            assert!(snap.forecast.enabled);
            assert_eq!(
                snap.forecast.algorithm_name,
                crate::forecast::FORECAST_ALGORITHM_NAME
            );
            assert!(snap.forecast.cpu_load.predicted_5m.is_finite());
            assert!((0.0..=100.0).contains(&snap.forecast.cpu_load.predicted_5m));
            assert_eq!(
                snap.forecast.cpu_timeline.future_predicted.len(),
                crate::forecast::FORECAST_HORIZON_STEPS
            );
            let temp_fcst = snap
                .forecast
                .cpu_temp_c
                .as_ref()
                .expect("CPU temp forecast should be populated");
            assert!(temp_fcst.predicted_5m.is_finite());
        }
        state.on_menu_did_close();

        // 3. Toggle back OFF -> stops sampling & clears snap.forecast.enabled == false immediately
        cfg.forecast_enabled = false;
        state.on_forecast_toggled(false, &cfg);
        let samples_after_disable = state.forecast_samples();
        assert!(state.last_forecast_tick.is_none());
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(!snap.visibility.show_forecast);
            assert!(!snap.forecast.enabled);
            assert!(snap.forecast.cpu_timeline.future_predicted.is_empty());
        }

        for _ in 0..10 {
            assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        }
        assert_eq!(
            state.forecast_samples(),
            samples_after_disable,
            "disabled forecast mode must perform zero sampling on ticks"
        );
        assert!(state.last_forecast_tick.is_none());

        assert!(state.on_menu_will_open(&cfg));
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(!snap.visibility.show_forecast);
            assert!(!snap.forecast.enabled);
        }
    }

    #[test]
    fn test_diagnostics_engine_lazy_and_disabled_zero_work() {
        let mut cfg = AppConfig::default();
        cfg.silicon_die_enabled = false;
        let mut state = LazyRenderState::new(&cfg);

        // 1. Disabled -> ZERO diagnostics samples and disabled snapshot
        for _ in 0..15 {
            assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        }
        assert_eq!(state.diagnostics_samples(), 0);
        assert!(state.last_diag_tick.is_none());

        assert!(state.on_menu_will_open(&cfg));
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(!snap.visibility.show_silicon_die);
            assert!(!snap.diagnostics.enabled);
        }
        state.on_menu_did_close();

        // 2. Toggle ON -> seeds sample & syncs lazily when menu opens
        cfg.silicon_die_enabled = true;
        state.on_silicon_die_toggled(true, &cfg);
        assert_eq!(state.diagnostics_samples(), 1);
        assert!(!state.shared_snapshot.lock().unwrap().diagnostics.enabled);

        assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        assert_eq!(state.diagnostics_samples(), 2);

        assert!(state.on_menu_will_open(&cfg));
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(snap.visibility.show_silicon_die);
            assert!(snap.diagnostics.enabled);
            assert!(!snap.diagnostics.workload_label.is_empty());
            assert!(snap.diagnostics.thermal_headroom_c.is_some());
        }
        state.on_menu_did_close();

        // 3. Toggle OFF -> resets cleanly and stops sampling
        cfg.silicon_die_enabled = false;
        state.on_silicon_die_toggled(false, &cfg);
        let frozen = state.diagnostics_samples();
        assert!(!state.shared_snapshot.lock().unwrap().diagnostics.enabled);
        assert!(!state.shared_snapshot.lock().unwrap().visibility.show_silicon_die);

        for _ in 0..5 {
            assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        }
        assert_eq!(state.diagnostics_samples(), frozen);
    }

    #[test]
    fn test_battery_vampire_lazy_and_disabled_zero_work() {
        let mut cfg = AppConfig::default();
        cfg.battery_vampire_enabled = false;
        let mut state = LazyRenderState::new(&cfg);

        // 1. Disabled -> ZERO sleep tracking and ZERO process vampire sampling
        for _ in 0..10 {
            assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        }
        assert_eq!(state.vampire_samples(), 0);
        assert!(state.vampire_sampler.sleep_tracker.latest_pmset.is_none());

        assert!(state.on_menu_will_open(&cfg));
        assert_eq!(state.vampire_samples(), 0);
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(!snap.visibility.show_battery_vampire);
            assert!(!snap.vampire.enabled);
        }
        state.on_menu_did_close();

        // 2. Toggle ON -> ticks update sleep tracker, ZERO proc_pid_rusage while menu closed!
        cfg.battery_vampire_enabled = true;
        state.on_battery_vampire_toggled(true, &cfg);
        for _ in 0..5 {
            assert!(!state.on_metrics_tick(sample_rich_metrics(), &cfg));
        }
        assert_eq!(
            state.vampire_samples(),
            0,
            "vampire per-process sampling must remain lazy while menu is closed"
        );
        assert_eq!(
            state.vampire_sampler.sleep_tracker.latest_pmset,
            Some(crate::vampire::PmsetSleepStats {
                sleep_count: 18,
                dark_wake_count: 11,
                user_wake_count: 7,
            })
        );

        // 3. Open menu -> samples lazily; close -> clears PID history cleanly
        assert!(state.on_menu_will_open(&cfg));
        assert_eq!(state.vampire_samples(), 1);
        assert!(!state.vampire_sampler.is_cold());
        {
            let snap = state.shared_snapshot.lock().unwrap();
            assert!(snap.visibility.show_battery_vampire);
            assert!(snap.vampire.enabled);
            assert_eq!(snap.vampire.dark_wake_count, Some(11));
        }
        state.on_menu_did_close();
        assert!(state.vampire_sampler.is_cold());
    }
}
