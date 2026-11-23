#![allow(unexpected_cfgs)]
#[macro_use]
extern crate objc;

mod autostart;
mod battery;
mod config;
mod diagnostics;
mod forecast;
mod graphics;
mod history;
mod metrics;
mod processes;
mod purge;
mod report;
mod tray;
mod vampire;

use config::AppConfig;
use graphics::{with_autorelease_pool, DashboardSnapshot};
use history::MetricsHistory;
use metrics::{Collector, SystemMetrics};
use objc::runtime::Class;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tray::{
    build_dashboard_snapshot, dispatch_to_main, Id, TrayUi, SHARED_INTERVAL_SECS, SHARED_TRAY,
};

fn print_help() {
    println!(
        "MacMon v{} - Native Graphical & Efficient macOS Menu Bar Monitor\n\n\
         USAGE:\n    \
             macmon [OPTIONS]\n\n\
         OPTIONS:\n    \
             -h, --help                 Print this help message\n    \
             -v, --version              Print version information\n    \
             --once                     Print current system metrics once to stdout and exit\n    \
             --purge                    Purge inactive memory and disk cache, then exit\n    \
             --render-preview <DIR>     Render Dark & Light Mode dashboard PNG previews into <DIR>\n    \
             --report [PATH]            Export self-contained HTML + SVG diagnostic report (default: ~/Desktop)\n\n\
         MENU BAR USAGE:\n    \
             Runs natively in the macOS menu bar with a Retina mini-graph widget\n    \
             and live CoreGraphics charts, per-core bars, expanded thermals, and\n    \
             customizable display settings.\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_once() {
    println!("Collecting system telemetry...");
    let mut collector = Collector::new();
    let mut m = collector.sample(500);
    m.sleep_stats = vampire::read_pmset_sleep_stats();

    println!(
        "\n=== MacMon v{} System Telemetry ===",
        env!("CARGO_PKG_VERSION")
    );

    // Hardware / Model & Uptime Header
    let hw_line = match (&m.chip_name, &m.mac_model) {
        (Some(c), Some(model)) => format!("Hardware:        {} ({})", c, model),
        (Some(c), None) => format!("Hardware:        {}", c),
        (None, Some(model)) => format!("Hardware:        {}", model),
        (None, None) => "Hardware:        Apple Silicon".to_string(),
    };
    println!("{}", hw_line);
    if let Some(up) = m.uptime_secs {
        println!("Uptime:          {}", SystemMetrics::format_uptime(up));
    }

    // Thermals
    println!("\n[THERMALS]");
    match (m.cpu_temp, m.cpu_temp_max) {
        (Some(c), Some(pk)) if (pk - c).abs() >= 0.5 => {
            println!("CPU Temperature: {:.1} °C (Peak {:.1} °C)", c, pk);
        }
        (Some(c), _) => {
            println!("CPU Temperature: {:.1} °C", c);
        }
        _ => {
            println!("CPU Temperature: N/A");
        }
    }
    match m.gpu_temp {
        Some(g) => println!("GPU Temperature: {:.1} °C", g),
        None => println!("GPU Temperature: N/A"),
    }
    if !m.thermal_sensors.is_empty() {
        println!("Detailed Sensors:");
        for s in &m.thermal_sensors {
            println!("  └─ {:<15} {:>5.1} °C  ({})", format!("{}:", s.name), s.temp_c, s.raw_key);
        }
    }

    // Processor & GPU
    println!("\n[PROCESSOR & GPU]");
    println!("Total CPU Load:  {:.1}%", m.cpu_load_pct);
    if m.tiers.is_empty() {
        println!("  └─ Cores:       Active");
    } else {
        for tier in &m.tiers {
            println!(
                "  └─ {:<10}  {:.1}% @ {:.2} GHz ({} cores)",
                format!("{}-Cores:", tier.label),
                tier.load_pct,
                tier.freq_mhz as f64 / 1000.0,
                tier.cores.len()
            );
            for chunk in tier.cores.chunks(3) {
                let row: Vec<String> = chunk
                    .iter()
                    .map(|c| {
                        format!(
                            "{:<3} {:>4.1}% @ {:.2} GHz",
                            format!("{}:", c.label),
                            c.load_pct,
                            c.freq_mhz as f64 / 1000.0
                        )
                    })
                    .collect();
                println!("       {}", row.join("   |   "));
            }
        }
    }
    if m.gpu_freq_mhz > 0 {
        println!(
            "GPU Utilization: {:.1}% @ {:.2} GHz",
            m.gpu_load_pct,
            m.gpu_freq_mhz as f64 / 1000.0
        );
    } else {
        println!("GPU Utilization: {:.1}%", m.gpu_load_pct);
    }
    match (m.gpu_mem_in_use_bytes, m.gpu_mem_alloc_bytes) {
        (Some(used), Some(alloc)) => {
            println!(
                "GPU VRAM:        {} in use / {} allocated",
                SystemMetrics::format_bytes(used),
                SystemMetrics::format_bytes(alloc)
            );
        }
        (Some(used), None) => {
            println!("GPU VRAM:        {} in use", SystemMetrics::format_bytes(used));
        }
        _ => {}
    }

    // Power Rails
    println!("\n[POWER RAILS]");
    println!("SoC Total:       {:.2} W", m.soc_power_w);
    println!("CPU:             {:.2} W", m.cpu_power_w);
    println!("GPU:             {:.2} W", m.gpu_power_w);
    println!("ANE:             {:.2} W", m.ane_power_w);
    println!("RAM:             {:.2} W", m.ram_power_w);
    println!("System:          {:.2} W", m.sys_power_w);
    if let Some(dc) = m.dc_in_power_w {
        println!("DC Input:        {:.2} W", dc);
    }

    // Memory & VM Stats
    println!("\n[MEMORY & SWAP]");
    println!(
        "RAM Usage:       {:.2} GB / {:.2} GB ({:.1}%)",
        m.ram_used_gb(),
        m.ram_total_gb(),
        m.ram_pct()
    );
    if let Some(p) = m.memory_pressure_pct {
        let level = if p < 40 {
            "Normal"
        } else if p < 70 {
            "Warning"
        } else {
            "Critical"
        };
        println!("Memory Pressure: {}% ({})", p, level);
    }
    if let Some(vm) = m.vm_details {
        println!(
            "Mach VM:         Wired: {:.2} GB | Active: {:.2} GB | Compressed: {:.2} GB | Free: {:.2} GB",
            vm.wired_gb(),
            vm.active_gb(),
            vm.compressed_gb(),
            vm.free_gb()
        );
    }
    println!(
        "Swap Usage:      {:.0} MB / {:.0} MB ({:.1}%)",
        m.swap_used_mb(),
        m.swap_total_mb(),
        m.swap_pct()
    );

    // Hardware & Activity
    println!("\n[HARDWARE & ACTIVITY]");
    if m.fans.is_empty() {
        println!("Fans:            Fanless / Silent (0 RPM)");
    } else {
        let fan_strs: Vec<String> = m
            .fans
            .iter()
            .map(|f| {
                if let Some(max) = f.max_rpm {
                    format!("{}: {} RPM (max {} RPM)", f.name, f.rpm, max)
                } else {
                    format!("{}: {} RPM", f.name, f.rpm)
                }
            })
            .collect();
        println!("Fans:            {}", fan_strs.join(" | "));
    }

    if let Some(pct) = m.battery_percent {
        let charging_str = if m.is_charging() {
            "Charging"
        } else if m.is_plugged() {
            "Plugged (Not charging)"
        } else {
            "On Battery"
        };
        let dc_str = match m.dc_in_power_w {
            Some(dc) => format!(" | DC In: {:.1} W", dc),
            None => String::new(),
        };
        println!("Battery:         {}% ({}{})", pct, charging_str, dc_str);
        if let Some(bd) = m.battery_details {
            let mut detail_parts = Vec::new();
            if let Some(h) = bd.health_pct {
                detail_parts.push(format!("Health {:.1}%", h));
            }
            if let Some(cyc) = bd.cycle_count {
                if let Some(max_cyc) = bd.design_cycle_count {
                    detail_parts.push(format!("Cycles {}/{}", cyc, max_cyc));
                } else {
                    detail_parts.push(format!("Cycles {}", cyc));
                }
            }
            if m.is_charging() {
                if let Some(mins) = bd.time_to_full_mins {
                    detail_parts.push(format!(
                        "{} to full",
                        battery::format_battery_duration(mins)
                    ));
                }
            } else if !m.is_plugged() {
                if let Some(mins) = bd.time_to_empty_mins {
                    detail_parts.push(format!(
                        "{} remaining",
                        battery::format_battery_duration(mins)
                    ));
                }
            } else if bd.fully_charged {
                detail_parts.push("Fully Charged".to_string());
            }
            if let Some(w) = bd.adapter_watts {
                detail_parts.push(format!("Adapter {} W PD", w));
            }
            if let Some(net) = bd.net_power_w {
                detail_parts.push(format!("Net {:+.1} W", net));
            }
            if !detail_parts.is_empty() {
                println!("  └─ Details:    {}", detail_parts.join(" | "));
            }
        }
    } else if m.is_plugged() {
        println!("Power Source:    AC Power");
    } else {
        println!("Battery:         N/A (Desktop / AC)");
    }

    let net_in_str = m
        .net_in_bytes_per_sec
        .map(SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    let net_out_str = m
        .net_out_bytes_per_sec
        .map(SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    println!("Network:         ↓ {} | ↑ {}", net_in_str, net_out_str);

    let disk_r_str = m
        .disk_read_bytes_per_sec
        .map(SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    let disk_w_str = m
        .disk_write_bytes_per_sec
        .map(SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    println!("Disk I/O:        R: {} | W: {}", disk_r_str, disk_w_str);

    // Top Processes
    let mut proc_sampler = processes::ProcessSampler::new();
    let procs = proc_sampler.sample_blocking(250, 5);
    println!("\n[TOP PROCESSES]");
    if procs.top_cpu.is_empty() {
        println!("Top CPU:         Unavailable");
    } else {
        println!("Top CPU:");
        for p in &procs.top_cpu {
            println!("  └─ {:<22} {:>5.1}%  ({})", p.name, p.cpu_pct, processes::format_mem_compact(p.mem_bytes));
        }
    }
    if procs.top_ram.is_empty() {
        println!("Top RAM:         Unavailable");
    } else {
        println!("Top RAM:");
        for p in &procs.top_ram {
            println!("  └─ {:<22} {:>6}", p.name, processes::format_mem_compact(p.mem_bytes));
        }
    }

    // 5-Minute Forecast Status
    let cfg = AppConfig::load();
    let forecast_state = if cfg.forecast_enabled { "ON" } else { "OFF" };
    let horizon_mins =
        (forecast::FORECAST_BUCKET_SECS as usize * forecast::FORECAST_HORIZON_STEPS) / 60;
    println!("\n[5-MIN FORECAST]");
    println!(
        "Forecast Mode:   {} ({}, {}s buckets, {}m comparison horizon)",
        forecast_state,
        forecast::FORECAST_ALGORITHM_NAME,
        forecast::FORECAST_BUCKET_SECS,
        horizon_mins,
    );

    let diag_state = if cfg.silicon_die_enabled { "ON" } else { "OFF" };
    let mut diag_engine = diagnostics::DiagnosticsEngine::new();
    let diag_input = tray::diagnostics_input_from_metrics(&m, &procs, None);
    diag_engine.push_sample(&diag_input, cfg.interval_secs.max(1) as f32);
    let diag = diag_engine.report();
    let hr_str = diag
        .thermal_headroom_c
        .map(|h| format!("{:.1} °C", h))
        .unwrap_or_else(|| "N/A".to_string());
    println!("\n[SILICON DIAGNOSTICS]");
    println!(
        "Die & Radar:     {} (Workload: {}, Efficiency: {}/100, Headroom: {}, Risk: {})",
        diag_state,
        diag.workload.label(),
        diag.efficiency_score,
        hr_str,
        diag.throttle_risk.label(),
    );

    let vamp_state = if cfg.battery_vampire_enabled { "ON" } else { "OFF" };
    let mut vamp_sampler = vampire::VampireSampler::new();
    vamp_sampler.sleep_tracker.observe_tick(
        m.battery_percent,
        m.battery_details.and_then(|d| d.current_capacity_mah),
        m.is_plugged(),
        m.sleep_stats,
    );
    let vamp_report = vamp_sampler.sample_blocking(
        250,
        5,
        tray::reference_power_for_vampire(&m),
    );
    println!("\n[BATTERY VAMPIRES & WAKEUPS]");
    println!(
        "Tracker Mode:    {} (Pkg Wakeups: {:.0}/s | Intr: {:.0}/s | Blockers: {})",
        vamp_state,
        vamp_report.total_pkg_wakeups_per_sec,
        vamp_report.total_intr_wakeups_per_sec,
        vamp_report.sleep_blockers.len(),
    );
    if !vamp_report.top_vampires.is_empty() {
        println!("Top Energy Vampires:");
        for v in &vamp_report.top_vampires {
            println!(
                "  └─ {:<22} Imp {:>5.1} | {:>5.1}% CPU | wk {:>6} | {} ({})",
                v.name,
                v.energy_impact,
                v.cpu_pct,
                vampire::format_wakeups_compact(v.pkg_wakeups_per_sec),
                vampire::format_power_compact(v.est_watts),
                v.tag.label(),
            );
        }
    }
    if !vamp_report.sleep_blockers.is_empty() {
        let list: Vec<String> = vamp_report
            .sleep_blockers
            .iter()
            .take(4)
            .map(|b| format!("{} ({})", b.name, b.scope_label()))
            .collect();
        println!("Sleep Blockers:  {}", list.join(", "));
    } else {
        println!("Sleep Blockers:  None (Sleep Allowed)");
    }
    if let Some(ref ls) = vamp_report.last_sleep {
        let drain_s = ls
            .drain_pct
            .map(|d| format!(", -{}%", d))
            .unwrap_or_default();
        println!(
            "Last Sleep:      {} (Wake: {}{})",
            vampire::format_sleep_duration(ls.duration_secs),
            ls.wake_reason,
            drain_s,
        );
    }
    if let Some(pm) = vamp_report.pmset_stats {
        println!(
            "pmset Counters:  Sleeps {} | Dark Wakes {} | User Wakes {}",
            pm.sleep_count, pm.dark_wake_count, pm.user_wake_count
        );
    }

    println!("======================================\n");
}

/// Seeds a smooth 60-sample `MetricsHistory` converging into a live `SystemMetrics` reading
/// so `--render-preview` shows rich historical curves anchored to current hardware readings.
fn seed_history_from_live(live: &SystemMetrics) -> MetricsHistory {
    let mut history = MetricsHistory::new();
    let n = history::HISTORY_CAPACITY;
    let base_cpu = live.cpu_load_pct;
    let base_p = live.p_core_load_pct();
    let base_e = live.e_core_load_pct();
    let base_gpu = live.gpu_load_pct;
    let base_ct = live.cpu_temp.unwrap_or(45.0);
    let base_gt = live.gpu_temp.unwrap_or(40.0);
    let base_ram = live.ram_pct() as f32;
    let base_pres = live.memory_pressure_pct.unwrap_or(20) as f32;
    let base_soc = live.soc_power_w.max(2.0);
    let base_dr = (live.disk_read_rate() as f32).max(256_000.0);
    let base_dw = (live.disk_write_rate() as f32).max(128_000.0);
    let base_ni = (live.net_in_rate() as f32).max(64_000.0);
    let base_no = (live.net_out_rate() as f32).max(16_000.0);

    for i in 0..(n - 1) {
        let t = i as f32 / (n as f32 - 1.0);
        let wave = (t * 10.5).sin();
        let ripple = (t * 19.0 + 0.7).cos();
        // Taper synthetic variance smoothly to 0 as we approach the real live sample
        let fade = 1.0 - t * 0.65;

        history
            .cpu_load
            .push((base_cpu + (wave * 7.5 + ripple * 3.5) * fade).clamp(1.0, 100.0));
        history
            .p_core_load
            .push((base_p + (wave * 10.0 + ripple * 4.5) * fade).clamp(0.0, 100.0));
        history
            .e_core_load
            .push((base_e + ((t * 8.0 + 1.1).sin() * 6.5 + ripple * 3.0) * fade).clamp(0.0, 100.0));
        history
            .gpu_load
            .push((base_gpu + ((t * 11.5 + 1.8).sin() * 6.0) * fade).clamp(0.0, 100.0));
        history
            .cpu_temp
            .push((base_ct + (wave * 2.4 + ripple * 1.1) * fade).clamp(25.0, 105.0));
        history
            .gpu_temp
            .push((base_gt + ((t * 6.0 + 0.5).cos() * 1.8) * fade).clamp(25.0, 100.0));
        history
            .ram_pct
            .push((base_ram - (1.0 - t) * 2.2 + wave * 0.8 * fade).clamp(5.0, 99.0));
        history
            .memory_pressure
            .push((base_pres + ripple * 2.0 * fade).clamp(0.0, 100.0));
        history
            .soc_power_w
            .push((base_soc + (wave * 1.4 + ripple * 0.7) * fade).max(0.5));
        history
            .disk_read_bps
            .push((base_dr * (0.35 + (t * 13.0).sin().abs() * 1.2)).max(0.0));
        history
            .disk_write_bps
            .push((base_dw * (0.30 + (t * 11.0 + 0.9).cos().abs() * 1.1)).max(0.0));
        history
            .net_in_bps
            .push((base_ni * (0.35 + (t * 14.0).sin().abs() * 1.3)).max(0.0));
        history
            .net_out_bps
            .push((base_no * (0.25 + (t * 16.0 + 0.4).cos().abs() * 1.0)).max(0.0));
    }

    // Final point is the exact live reading
    history.push(live);
    history
}

fn build_seeded_experimental_snapshot(
    collector: &mut Collector,
    cfg: &AppConfig,
) -> DashboardSnapshot {
    let mut live = collector.sample(250);
    live.sleep_stats = vampire::read_pmset_sleep_stats();

    if !live.all_cores().is_empty() && live.cpu_temp.is_some() {
        let hist = seed_history_from_live(&live);
        let mut s = build_dashboard_snapshot(&live, &hist, cfg);
        let mut ps = processes::ProcessSampler::new();
        let procs = ps.sample_blocking(250, 5);
        tray::sync_dashboard_processes(&mut s, &procs, false);

        let forecast_engine =
            forecast::ForecastEngine::seed_demo_from_live(tray::forecast_input_from_metrics(&live));
        tray::sync_dashboard_forecast(&mut s, &forecast_engine, cfg.forecast_enabled);
        s.visibility.show_forecast = cfg.forecast_enabled;

        let f_temp = s.forecast.cpu_temp_c.as_ref().map(|t| t.predicted_5m);
        let diag_input = tray::diagnostics_input_from_metrics(&live, &procs, f_temp);
        let diag_engine = diagnostics::DiagnosticsEngine::seed_demo_from_live(&diag_input);
        tray::sync_dashboard_diagnostics(&mut s, &diag_engine, cfg.silicon_die_enabled);
        s.visibility.show_silicon_die = cfg.silicon_die_enabled;

        let mut vamp_sampler = vampire::VampireSampler::new();
        vamp_sampler.sleep_tracker.observe_tick(
            live.battery_percent,
            live.battery_details.and_then(|d| d.current_capacity_mah),
            live.is_plugged(),
            live.sleep_stats,
        );
        let vrep = vamp_sampler.sample_blocking(
            200,
            5,
            tray::reference_power_for_vampire(&live),
        );
        tray::sync_dashboard_vampire(&mut s, &vrep, cfg.battery_vampire_enabled);
        s.visibility.show_battery_vampire = cfg.battery_vampire_enabled;
        s
    } else {
        // Fallback when IOReport/SMC is unavailable (e.g. sandboxed CI):
        // use realistic Apple M4 reference snapshot enriched with real host identity where available.
        let mut snap = DashboardSnapshot::sample_apple_m4_experimental();
        snap.app_version = env!("CARGO_PKG_VERSION").to_string();
        if let Some(chip) = live.chip_name {
            snap.chip_name = chip;
        }
        if let Some(model) = live.mac_model {
            snap.mac_model = Some(model);
        }
        if let Some(up) = live.uptime_secs {
            snap.uptime_secs = Some(up);
        }
        snap.temp_scale = tray::temp_scale_from_unit(cfg.temp_unit);
        snap.visibility.show_forecast = cfg.forecast_enabled;
        if !cfg.forecast_enabled {
            snap.forecast = graphics::ForecastSnapshot::default();
        }
        snap.visibility.show_silicon_die = cfg.silicon_die_enabled;
        if !cfg.silicon_die_enabled {
            snap.diagnostics = graphics::DiagnosticsSnapshot::default();
        }
        snap.visibility.show_battery_vampire = cfg.battery_vampire_enabled;
        if !cfg.battery_vampire_enabled {
            snap.vampire = graphics::BatteryVampireSnapshot::default();
        }
        snap
    }
}

fn run_export_report(out_path: Option<PathBuf>) -> Result<(), String> {
    let cfg = AppConfig::load();
    let mut collector = Collector::new();
    let snap = build_seeded_experimental_snapshot(&mut collector, &cfg);
    let target = out_path.unwrap_or_else(report::default_report_path);
    let saved = report::export_html_report(&snap, &target)?;
    println!("Exported MacMon diagnostic report: {}", saved.display());
    Ok(())
}

fn run_render_preview(out_dir: &Path) -> Result<(), String> {
    with_autorelease_pool(|| unsafe {
        if let Some(app_cls) = Class::get("NSApplication") {
            let app: Id = msg_send![app_cls, sharedApplication];
            // NSApplicationActivationPolicyProhibited (2) so headless CLI never flashes Dock icon
            let _: () = msg_send![app, setActivationPolicy: 2isize];
        }
    });

    let mut collector = Collector::new();
    let cfg = AppConfig::default();
    let snapshot = build_seeded_experimental_snapshot(&mut collector, &cfg);

    let dark_path = out_dir.join("preview_dark.png");
    let light_path = out_dir.join("preview_light.png");
    let hud_dark_path = out_dir.join("preview_hud_dark.png");
    let hud_light_path = out_dir.join("preview_hud_light.png");
    let gray_dark_path = out_dir.join("preview_grayscale_dark.png");
    let gray_light_path = out_dir.join("preview_grayscale_light.png");
    let hud_gray_dark_path = out_dir.join("preview_hud_grayscale_dark.png");
    let hud_gray_light_path = out_dir.join("preview_hud_grayscale_light.png");

    graphics::render_dashboard_preview_png(&snapshot, true, &dark_path)?;
    graphics::render_dashboard_preview_png(&snapshot, false, &light_path)?;
    graphics::render_hud_preview_png(&snapshot, true, &hud_dark_path)?;
    graphics::render_hud_preview_png(&snapshot, false, &hud_light_path)?;

    let mut gray_snap = snapshot.clone();
    gray_snap.theme_style = graphics::ThemeStyle::Grayscale;
    graphics::render_dashboard_preview_png(&gray_snap, true, &gray_dark_path)?;
    graphics::render_dashboard_preview_png(&gray_snap, false, &gray_light_path)?;
    graphics::render_hud_preview_png(&gray_snap, true, &hud_gray_dark_path)?;
    graphics::render_hud_preview_png(&gray_snap, false, &hud_gray_light_path)?;

    println!("Rendered MacMon v{} previews:", env!("CARGO_PKG_VERSION"));
    println!("  Dark:            {}", dark_path.display());
    println!("  Light:           {}", light_path.display());
    println!("  HUD Dark:        {}", hud_dark_path.display());
    println!("  HUD Light:       {}", hud_light_path.display());
    println!("  Grayscale Dark:  {}", gray_dark_path.display());
    println!("  Grayscale Light: {}", gray_light_path.display());
    println!("  HUD Gray Dark:   {}", hud_gray_dark_path.display());
    println!("  HUD Gray Light:  {}", hud_gray_light_path.display());
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() > 1 {
        match args[1].as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "-v" | "--version" => {
                println!("macmon v{}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--once" => {
                print_once();
                return;
            }
            "--purge" => {
                println!("Purging inactive memory cache...");
                let before = purge::get_free_bytes();
                let freed = purge::purge_memory();
                let after = purge::get_free_bytes();
                println!(
                    "Purge completed!\n  Before Free: {:.2} GB\n  After Free:  {:.2} GB\n  Freed:       {:.2} GB",
                    before as f64 / 1024.0 / 1024.0 / 1024.0,
                    after as f64 / 1024.0 / 1024.0 / 1024.0,
                    freed as f64 / 1024.0 / 1024.0 / 1024.0,
                );
                return;
            }
            "--render-preview" => {
                let dir = match args.get(2) {
                    Some(d) => PathBuf::from(d),
                    None => {
                        eprintln!("Usage: macmon --render-preview <DIR>");
                        std::process::exit(1);
                    }
                };
                if let Err(e) = run_render_preview(&dir) {
                    eprintln!("Error rendering previews: {e}");
                    std::process::exit(1);
                }
                return;
            }
            arg if arg.starts_with("--render-preview=") => {
                let dir = PathBuf::from(&arg["--render-preview=".len()..]);
                if dir.as_os_str().is_empty() {
                    eprintln!("Usage: macmon --render-preview <DIR>");
                    std::process::exit(1);
                }
                if let Err(e) = run_render_preview(&dir) {
                    eprintln!("Error rendering previews: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "--report" => {
                let path = args
                    .get(2)
                    .filter(|s| !s.starts_with('-'))
                    .map(PathBuf::from);
                if let Err(e) = run_export_report(path) {
                    eprintln!("Error exporting HTML report: {e}");
                    std::process::exit(1);
                }
                return;
            }
            arg if arg.starts_with("--report=") => {
                let p = &arg["--report=".len()..];
                let path = if p.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(p))
                };
                if let Err(e) = run_export_report(path) {
                    eprintln!("Error exporting HTML report: {e}");
                    std::process::exit(1);
                }
                return;
            }
            other => {
                eprintln!("Unknown argument: {other}\nRun 'macmon --help' for usage.");
                std::process::exit(1);
            }
        }
    }

    unsafe {
        // Top-level Cocoa autorelease pool for application lifecycle
        let pool_cls = Class::get("NSAutoreleasePool").expect("NSAutoreleasePool class");
        let pool: Id = msg_send![pool_cls, alloc];
        let pool: Id = msg_send![pool, init];

        // Initialize NSApplication
        let app_cls = Class::get("NSApplication").expect("NSApplication class");
        let app: Id = msg_send![app_cls, sharedApplication];

        // Activation policy: Accessory (1) -> No dock icon, strictly menu bar
        let _: () = msg_send![app, setActivationPolicy: 1isize];

        // Load config and create Tray UI
        let config = AppConfig::load();
        let tray_ui = Arc::new(Mutex::new(TrayUi::new(config)));
        let _ = SHARED_TRAY.set(Arc::clone(&tray_ui));

        // Spawn single-wakeup background collector thread
        thread::spawn(move || {
            let mut collector = Collector::new();
            let mut cached_waketime = vampire::read_kernel_waketime_sec();
            let mut cached_pmset = vampire::read_pmset_sleep_stats();

            // Quick initial sample so startup metrics appear immediately without waiting a full interval
            let mut initial = collector.sample(250);
            initial.sleep_stats = cached_pmset;
            dispatch_to_main(move || {
                if let Some(tray_arc) = SHARED_TRAY.get() {
                    if let Ok(mut tray) = tray_arc.lock() {
                        tray.update_metrics(initial);
                    }
                }
            });

            // Single-wakeup steady-state loop using `sample_now()` over the full `interval_secs`
            loop {
                let interval_secs = SHARED_INTERVAL_SECS.load(Ordering::SeqCst).max(1);
                thread::sleep(Duration::from_secs(interval_secs));

                let mut metrics = collector.sample_now();
                let cur_wt = vampire::read_kernel_waketime_sec();
                if cur_wt != cached_waketime {
                    cached_waketime = cur_wt;
                    cached_pmset = vampire::read_pmset_sleep_stats();
                }
                metrics.sleep_stats = cached_pmset;

                dispatch_to_main(move || {
                    if let Some(tray_arc) = SHARED_TRAY.get() {
                        if let Ok(mut tray) = tray_arc.lock() {
                            tray.update_metrics(metrics);
                        }
                    }
                });
            }
        });

        println!("MacMon v{} running in macOS menu bar.", env!("CARGO_PKG_VERSION"));

        // Start AppKit RunLoop
        let _: () = msg_send![app, run];

        let _: () = msg_send![pool, release];
    }
}
