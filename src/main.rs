#![allow(unexpected_cfgs)]
#[macro_use]
extern crate objc;

mod autostart;
mod config;
mod graphics;
mod history;
mod metrics;
mod purge;
mod tray;

use config::AppConfig;
use metrics::Collector;
use objc::runtime::Class;
use std::env;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tray::{dispatch_to_main, Id, TrayUi, SHARED_INTERVAL_SECS, SHARED_TRAY};

fn print_help() {
    println!(
        "MacMon - Minimalist & Efficient macOS Menu Bar Monitor\n\n\
         USAGE:\n    \
             macmon [OPTIONS]\n\n\
         OPTIONS:\n    \
             -h, --help       Print this help message\n    \
             -v, --version    Print version information\n    \
             --once           Print current system metrics once to stdout and exit\n    \
             --purge          Purge inactive memory and disk cache, then exit\n\n\
         MENU BAR USAGE:\n    \
             Runs in the macOS menu bar (status item).\n    \
             Click the menu bar item to view detailed telemetry, change display style,\n    \
             or change the update interval.\n"
    );
}

fn print_once() {
    println!("Collecting system telemetry...");
    let mut collector = Collector::new();
    let m = collector.sample(500);

    println!("\n=== MacMon System Telemetry ===");

    // Hardware / Model Header
    let hw_line = match (&m.chip_name, &m.mac_model) {
        (Some(c), Some(model)) => format!("Hardware:        {} ({})", c, model),
        (Some(c), None) => format!("Hardware:        {}", c),
        (None, Some(model)) => format!("Hardware:        {}", model),
        (None, None) => "Hardware:        Apple Silicon".to_string(),
    };
    println!("{}", hw_line);

    // Thermals
    println!("\n[THERMALS]");
    match (m.cpu_temp, m.gpu_temp) {
        (Some(c), Some(g)) => {
            println!("CPU Temperature: {:.1} °C", c);
            println!("GPU Temperature: {:.1} °C", g);
        }
        (Some(c), None) => {
            println!("CPU Temperature: {:.1} °C", c);
            println!("GPU Temperature: N/A");
        }
        _ => {
            println!("CPU Temperature: N/A");
            println!("GPU Temperature: N/A");
        }
    }

    // Processor
    println!("\n[PROCESSOR]");
    println!("Total CPU Load:  {:.1}%", m.cpu_load_pct);
    if m.tiers.is_empty() {
        println!("  └─ Cores:       Active");
    } else {
        for tier in &m.tiers {
            println!(
                "  └─ {:<10}  {:.1}% @ {:.2} GHz",
                format!("{}-Cores:", tier.label),
                tier.load_pct,
                tier.freq_mhz as f64 / 1000.0
            );
        }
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
        println!("Fans:            Fanless / Inactive (0 RPM)");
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
    } else if m.is_plugged() {
        println!("Power Source:    AC Power");
    } else {
        println!("Battery:         N/A (Desktop / AC)");
    }

    let net_in_str = m
        .net_in_bytes_per_sec
        .map(metrics::SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    let net_out_str = m
        .net_out_bytes_per_sec
        .map(metrics::SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    println!("Network:         ↓ {} | ↑ {}", net_in_str, net_out_str);

    let disk_r_str = m
        .disk_read_bytes_per_sec
        .map(metrics::SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    let disk_w_str = m
        .disk_write_bytes_per_sec
        .map(metrics::SystemMetrics::format_rate)
        .unwrap_or_else(|| "0 B/s".into());
    println!("Disk I/O:        R: {} | W: {}", disk_r_str, disk_w_str);

    println!("===============================\n");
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
            other => {
                eprintln!("Unknown argument: {other}\nRun 'macmon --help' for usage.");
                std::process::exit(1);
            }
        }
    }

    unsafe {
        // Create top-level Cocoa autorelease pool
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

        // Spawn background collector thread
        thread::spawn(move || {
            let mut collector = Collector::new();

            loop {
                let interval_secs = SHARED_INTERVAL_SECS.load(Ordering::SeqCst);
                let sample_window_ms = match interval_secs {
                    1 => 250,
                    2 => 400,
                    _ => 500,
                };

                let metrics = collector.sample(sample_window_ms);

                // Dispatch UI update to main Cocoa thread
                dispatch_to_main(move || {
                    if let Some(tray_arc) = SHARED_TRAY.get() {
                        let mut tray = tray_arc.lock().unwrap();
                        tray.update_metrics(metrics);
                    }
                });

                let total_sleep_ms = (interval_secs * 1000).saturating_sub(sample_window_ms as u64);
                thread::sleep(Duration::from_millis(total_sleep_ms));
            }
        });

        println!("MacMon running in macOS menu bar.");

        // Start AppKit RunLoop
        let _: () = msg_send![app, run];

        let _: () = msg_send![pool, release];
    }
}
