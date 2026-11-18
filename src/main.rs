#![allow(unexpected_cfgs)]
#[macro_use]
extern crate objc;

mod autostart;
mod config;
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

    println!("\n=== MacMon System Metrics ===");
    if let Some(t) = m.cpu_temp {
        println!("CPU Temperature: {:.1} °C", t);
    } else {
        println!("CPU Temperature: N/A");
    }
    if let Some(g) = m.gpu_temp {
        println!("GPU Temperature: {:.1} °C", g);
    }
    println!("CPU Load:        {:.1}%", m.cpu_load_pct);
    for tier in &m.tiers {
        println!(
            "  └─ {}-Cores:     {:.1}% @ {:.2} GHz",
            tier.label,
            tier.load_pct,
            tier.freq_mhz as f64 / 1000.0
        );
    }
    println!(
        "Power:           CPU {:.2} W | SoC {:.2} W",
        m.cpu_power_w, m.soc_power_w
    );
    println!(
        "Memory (RAM):    {:.2} GB / {:.2} GB ({:.1}%)",
        m.ram_used_gb(),
        m.ram_total_gb(),
        m.ram_pct()
    );
    if let Some(p) = m.memory_pressure_pct {
        println!("Memory Pressure: {}%", p);
    }
    println!(
        "Swap Usage:      {:.0} MB / {:.0} MB",
        m.swap_used_mb(),
        m.swap_total_mb()
    );
    println!("=============================\n");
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
