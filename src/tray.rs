#![allow(unexpected_cfgs)]

use crate::config::{AppConfig, DisplayStyle};
use crate::metrics::{FanInfo, SystemMetrics, TierInfo};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

pub type Id = *mut Object;
pub const NIL: Id = std::ptr::null_mut();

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
    let boxed = unsafe { Box::from_raw(ctx as *mut Box<dyn FnOnce() + Send>) };
    boxed();
}

pub fn ns_string(s: &str) -> Id {
    unsafe {
        let cls = Class::get("NSString").expect("NSString class");
        let bytes = s.as_ptr() as *const c_void;
        let obj: Id = msg_send![cls, alloc];
        let utf8_encoding: usize = 4;
        msg_send![obj, initWithBytes:bytes length:s.len() encoding:utf8_encoding]
    }
}

/// Renders a subtle, clean Unicode visual mini-meter/bar (e.g. `[■■■■□□□□]`).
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

// Menu Item Formatting Helpers
pub fn format_header(chip: Option<&str>, model: Option<&str>) -> String {
    match (chip, model) {
        (Some(c), Some(model)) => format!(" {} ({})", c, model),
        (Some(c), None) => format!(" {}", c),
        (None, Some(model)) => format!(" Mac ({})", model),
        (None, None) => " Mac System Monitor".to_string(),
    }
}

pub fn format_cpu_temp(temp: Option<f32>) -> String {
    match temp {
        Some(c) => format!("  CPU Temp:        {:.1} °C", c),
        None => "  CPU Temp:        --".to_string(),
    }
}

pub fn format_gpu_temp(temp: Option<f32>) -> String {
    match temp {
        Some(g) => format!("  GPU Temp:        {:.1} °C", g),
        None => "  GPU Temp:        N/A".to_string(),
    }
}

pub fn format_cpu_load(load_pct: f32) -> String {
    let bar = render_bar(load_pct, 8);
    format!("  Total Load:      {} {:.1}%", bar, load_pct)
}

pub fn format_cpu_tiers(tiers: &[TierInfo]) -> String {
    if !tiers.is_empty() {
        let mut parts = Vec::new();
        for t in tiers {
            let freq_ghz = t.freq_mhz as f64 / 1000.0;
            parts.push(format!("{}-Cores: {:.1}% @ {:.2} GHz", t.label, t.load_pct, freq_ghz));
        }
        format!("  {}", parts.join("  |  "))
    } else {
        "  Cores:           Active".to_string()
    }
}

pub fn format_power(m: &SystemMetrics) -> String {
    format!(
        "  Power:           CPU {:.2} W | GPU {:.2} W | ANE {:.2} W | SoC {:.2} W",
        m.cpu_power_w, m.gpu_power_w, m.ane_power_w, m.soc_power_w
    )
}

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

pub fn format_swap(m: &SystemMetrics) -> String {
    format!(
        "  Swap Usage:      {:.0} MB / {:.0} MB ({:.0}%)",
        m.swap_used_mb(),
        m.swap_total_mb(),
        m.swap_pct()
    )
}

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

pub fn format_disk(m: &SystemMetrics) -> String {
    format!(
        "  Disk I/O:        R: {} | W: {}",
        SystemMetrics::format_rate(m.disk_read_rate()),
        SystemMetrics::format_rate(m.disk_write_rate())
    )
}

pub fn format_network(m: &SystemMetrics) -> String {
    format!(
        "  Network:         ↓ {} | ↑ {}",
        SystemMetrics::format_rate(m.net_in_rate()),
        SystemMetrics::format_rate(m.net_out_rate())
    )
}

// Menu Action Tags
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

pub static SHARED_INTERVAL_SECS: AtomicU64 = AtomicU64::new(2);
pub static SHARED_TRAY: OnceLock<Arc<Mutex<TrayUi>>> = OnceLock::new();

pub struct TrayUi {
    pub _status_item: Id,
    pub status_button: Id,
    pub _menu: Id,

    // Dynamic menu item pointers
    pub item_header: Id,

    // Thermals
    pub item_cpu_temp: Id,
    pub item_gpu_temp: Id,

    // Processor
    pub item_cpu_load: Id,
    pub item_cpu_tiers: Id,
    pub item_power: Id,

    // Memory
    pub item_ram: Id,
    pub item_vm_stats: Id,
    pub item_pressure: Id,
    pub item_swap: Id,
    pub item_purge: Id,

    // Hardware & Activity
    pub item_fans: Id,
    pub item_battery: Id,
    pub item_disk: Id,
    pub item_net: Id,

    // Quick Actions
    pub _item_copy_stats: Id,

    // Launch at login item
    pub item_launch_at_login: Id,

    // Style items
    pub item_style_compact: Id,
    pub item_style_icons: Id,
    pub item_style_minimal: Id,
    pub item_style_detailed: Id,

    // Interval items
    pub item_interval_1s: Id,
    pub item_interval_2s: Id,
    pub item_interval_3s: Id,
    pub item_interval_5s: Id,

    // App state
    pub config: AppConfig,
    pub latest_metrics: Option<SystemMetrics>,
}

unsafe impl Send for TrayUi {}
unsafe impl Sync for TrayUi {}

impl TrayUi {
    pub fn new(config: AppConfig) -> Self {
        unsafe {
            // Ensure application icon is recognized cleanly by macOS
            setup_app_icon();

            // Register Action Handler Class
            register_action_handler_class();

            let handler_cls = Class::get("MacMonActionHandler").unwrap();
            let handler: Id = msg_send![handler_cls, alloc];
            let handler: Id = msg_send![handler, init];

            // 1. Status Item in macOS menu bar
            let status_bar_cls = Class::get("NSStatusBar").unwrap();
            let status_bar: Id = msg_send![status_bar_cls, systemStatusBar];
            let status_item: Id = msg_send![status_bar, statusItemWithLength: -1.0f64];

            let button: Id = msg_send![status_item, button];

            // Set monospaced digit font on status button so width doesn't jitter
            let font_cls = Class::get("NSFont").unwrap();
            let font: Id = msg_send![font_cls, monospacedDigitSystemFontOfSize:12.5f64 weight:0.0f64];
            let _: () = msg_send![button, setFont: font];

            let initial_title = ns_string("macmon...");
            let _: () = msg_send![button, setTitle: initial_title];

            // 2. Menu Structure
            let menu_cls = Class::get("NSMenu").unwrap();
            let item_cls = Class::get("NSMenuItem").unwrap();

            let menu: Id = msg_send![menu_cls, alloc];
            let menu: Id = msg_send![menu, init];
            let _: () = msg_send![menu, setAutoenablesItems: 0isize]; // NO

            let empty_key = ns_string("");

            // Header Item (Mac Model / Chip info)
            let item_header = add_section_header(menu, " Mac System Monitor");

            add_separator(menu);

            // THERMALS Section
            add_section_header(menu, "THERMALS");
            let item_cpu_temp = add_info_item(menu, "  CPU Temp:        --");
            let item_gpu_temp = add_info_item(menu, "  GPU Temp:        --");

            add_separator(menu);

            // PROCESSOR Section
            add_section_header(menu, "PROCESSOR");
            let item_cpu_load = add_info_item(menu, "  Total Load:      [□□□□□□□□] --%");
            let item_cpu_tiers = add_info_item(menu, "  Cores:           --");
            let item_power = add_info_item(menu, "  Power:           --");

            add_separator(menu);

            // MEMORY Section
            add_section_header(menu, "MEMORY");
            let item_ram = add_info_item(menu, "  RAM Usage:       [□□□□□□□□] --");
            let item_vm_stats = add_info_item(menu, "  Mach VM:         --");
            let item_pressure = add_info_item(menu, "  Pressure:        [□□□□□□□□] --");
            let item_swap = add_info_item(menu, "  Swap Usage:      --");

            // Purge Inactive Memory Action
            let item_purge = add_action_item(
                menu,
                handler,
                "🧹 Purge Inactive Memory",
                TAG_PURGE_MEMORY,
            );

            add_separator(menu);

            // HARDWARE & ACTIVITY Section
            add_section_header(menu, "HARDWARE & ACTIVITY");
            let item_fans = add_info_item(menu, "  Fans:            --");
            let item_battery = add_info_item(menu, "  Battery:         --");
            let item_disk = add_info_item(menu, "  Disk I/O:        --");
            let item_net = add_info_item(menu, "  Network:         --");

            add_separator(menu);

            // Quick Copy Action
            let item_copy_stats = add_action_item(
                menu,
                handler,
                "📋 Copy Telemetry to Clipboard",
                TAG_COPY_STATS,
            );

            add_separator(menu);

            // Display Style Submenu
            let style_parent: Id = msg_send![item_cls, alloc];
            let style_title = ns_string("Display Style");
            let style_parent: Id = msg_send![style_parent, initWithTitle:style_title action:NIL keyEquivalent:empty_key];
            let style_menu: Id = msg_send![menu_cls, alloc];
            let style_menu: Id = msg_send![style_menu, init];
            let _: () = msg_send![style_menu, setAutoenablesItems: 0isize];
            let _: () = msg_send![style_parent, setSubmenu: style_menu];
            let _: () = msg_send![menu, addItem: style_parent];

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
                "Detailed  (CPU 42°C 12% | RAM 8.2G)",
                TAG_STYLE_DETAILED,
            );

            // Interval Submenu
            let interval_parent: Id = msg_send![item_cls, alloc];
            let interval_title = ns_string("Update Interval");
            let interval_parent: Id = msg_send![interval_parent, initWithTitle:interval_title action:NIL keyEquivalent:empty_key];
            let interval_menu: Id = msg_send![menu_cls, alloc];
            let interval_menu: Id = msg_send![interval_menu, init];
            let _: () = msg_send![interval_menu, setAutoenablesItems: 0isize];
            let _: () = msg_send![interval_parent, setSubmenu: interval_menu];
            let _: () = msg_send![menu, addItem: interval_parent];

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

            // Launch at Login
            let item_launch_at_login = add_action_item(
                menu,
                handler,
                "Launch at Login",
                TAG_LAUNCH_AT_LOGIN,
            );

            add_separator(menu);

            // Quit item
            let quit_item: Id = msg_send![item_cls, alloc];
            let quit_title = ns_string("Quit MacMon");
            let q_key = ns_string("q");
            let quit_item: Id = msg_send![quit_item, initWithTitle:quit_title action:sel!(terminate:) keyEquivalent:q_key];
            let _: () = msg_send![menu, addItem: quit_item];

            // Attach menu to status item
            let _: () = msg_send![status_item, setMenu: menu];

            SHARED_INTERVAL_SECS.store(config.interval_secs, Ordering::SeqCst);

            let tray = Self {
                _status_item: status_item,
                status_button: button,
                _menu: menu,

                item_header,

                item_cpu_temp,
                item_gpu_temp,

                item_cpu_load,
                item_cpu_tiers,
                item_power,

                item_ram,
                item_vm_stats,
                item_pressure,
                item_swap,
                item_purge,

                item_fans,
                item_battery,
                item_disk,
                item_net,

                _item_copy_stats: item_copy_stats,
                item_launch_at_login,

                item_style_compact,
                item_style_icons,
                item_style_minimal,
                item_style_detailed,

                item_interval_1s,
                item_interval_2s,
                item_interval_3s,
                item_interval_5s,

                config,
                latest_metrics: None,
            };

            tray.update_checkmarks();
            tray
        }
    }

    pub fn update_metrics(&mut self, m: SystemMetrics) {
        unsafe {
            // Status bar title
            let title = m.format_title(self.config.style);
            let ns_title = ns_string(&title);
            let _: () = msg_send![self.status_button, setTitle: ns_title];

            // 1. Header (Hardware / Chip info)
            let hw_title = format_header(m.chip_name.as_deref(), m.mac_model.as_deref());
            set_item_title(self.item_header, &hw_title);

            // 2. Thermals
            let cpu_temp_str = format_cpu_temp(m.cpu_temp);
            set_item_title(self.item_cpu_temp, &cpu_temp_str);

            let gpu_temp_str = format_gpu_temp(m.gpu_temp);
            set_item_title(self.item_gpu_temp, &gpu_temp_str);

            // 3. Processor
            let load_str = format_cpu_load(m.cpu_load_pct);
            set_item_title(self.item_cpu_load, &load_str);

            let tiers_str = format_cpu_tiers(&m.tiers);
            set_item_title(self.item_cpu_tiers, &tiers_str);

            let power_str = format_power(&m);
            set_item_title(self.item_power, &power_str);

            // 4. Memory
            let ram_str = format_ram(&m);
            set_item_title(self.item_ram, &ram_str);

            let vm_str = format_vm_stats(&m);
            set_item_title(self.item_vm_stats, &vm_str);

            let pressure_str = format_pressure(&m);
            set_item_title(self.item_pressure, &pressure_str);

            let swap_str = format_swap(&m);
            set_item_title(self.item_swap, &swap_str);

            // 5. Hardware & Activity
            let fans_str = format_fans(&m.fans);
            set_item_title(self.item_fans, &fans_str);

            let battery_str = format_battery(&m);
            set_item_title(self.item_battery, &battery_str);

            let disk_str = format_disk(&m);
            set_item_title(self.item_disk, &disk_str);

            let net_str = format_network(&m);
            set_item_title(self.item_net, &net_str);

            self.latest_metrics = Some(m);
        }
    }

    pub fn set_style(&mut self, style: DisplayStyle) {
        self.config.style = style;
        self.config.save();
        self.update_checkmarks();
        if let Some(ref m) = self.latest_metrics {
            unsafe {
                let title = m.format_title(self.config.style);
                let ns_title = ns_string(&title);
                let _: () = msg_send![self.status_button, setTitle: ns_title];
            }
        }
    }

    pub fn set_interval(&mut self, secs: u64) {
        self.config.interval_secs = secs;
        self.config.save();
        SHARED_INTERVAL_SECS.store(secs, Ordering::SeqCst);
        self.update_checkmarks();
    }

    pub fn copy_stats_to_clipboard(&self) {
        if let Some(ref m) = self.latest_metrics {
            let hw_line = match (&m.chip_name, &m.mac_model) {
                (Some(c), Some(model)) => format!("Hardware: {}\nModel: {}\n", c, model),
                (Some(c), None) => format!("Hardware: {}\n", c),
                (None, Some(model)) => format!("Model: {}\n", model),
                (None, None) => String::new(),
            };

            let fans_line = if m.fans.is_empty() {
                "Fans: Fanless / Silent\n".to_string()
            } else {
                let parts: Vec<String> = m.fans.iter().map(|f| format!("{}: {} RPM", f.name, f.rpm)).collect();
                format!("Fans: {}\n", parts.join(" | "))
            };

            let battery_line = if let Some(pct) = m.battery_percent {
                format!(
                    "Battery: {}% (Charging: {}, Plugged: {}{})\n",
                    pct,
                    m.is_charging(),
                    m.is_plugged(),
                    match m.dc_in_power_w {
                        Some(dc) => format!(" | DC In: {:.1} W", dc),
                        None => String::new(),
                    }
                )
            } else {
                "Battery: N/A (Desktop / AC)\n".to_string()
            };

            let vm_line = if let Some(vm) = m.vm_details {
                format!(
                    "Mach VM: Wired {:.2} GB | Active {:.2} GB | Compressed {:.2} GB | Free {:.2} GB\n",
                    vm.wired_gb(),
                    vm.active_gb(),
                    vm.compressed_gb(),
                    vm.free_gb()
                )
            } else {
                String::new()
            };

            let text = format!(
                "--- MacMon Telemetry ---\n\
                 {}\
                 CPU Temp: {:.1} °C (GPU: {})\n\
                 CPU Load: {:.1}%\n\
                 Power: CPU {:.2} W | GPU {:.2} W | ANE {:.2} W | SoC {:.2} W\n\
                 RAM: {:.2} GB / {:.2} GB ({:.1}%)\n\
                 {}\
                 Swap: {:.0} MB / {:.0} MB ({:.1}%)\n\
                 Pressure: {}%\n\
                 {}\
                 {}\
                 Disk I/O: R: {} | W: {}\n\
                 Network: ↓ {} | ↑ {}\n",
                hw_line,
                m.cpu_temp.unwrap_or(0.0),
                m.gpu_temp.map(|g| format!("{:.1} °C", g)).unwrap_or_else(|| "N/A".into()),
                m.cpu_load_pct,
                m.cpu_power_w,
                m.gpu_power_w,
                m.ane_power_w,
                m.soc_power_w,
                m.ram_used_gb(),
                m.ram_total_gb(),
                m.ram_pct(),
                vm_line,
                m.swap_used_mb(),
                m.swap_total_mb(),
                m.swap_pct(),
                m.memory_pressure_pct.unwrap_or(0),
                fans_line,
                battery_line,
                SystemMetrics::format_rate(m.disk_read_rate()),
                SystemMetrics::format_rate(m.disk_write_rate()),
                SystemMetrics::format_rate(m.net_in_rate()),
                SystemMetrics::format_rate(m.net_out_rate()),
            );

            unsafe {
                let pb_cls = Class::get("NSPasteboard").unwrap();
                let pb: Id = msg_send![pb_cls, generalPasteboard];
                let _: () = msg_send![pb, clearContents];
                let str_obj = ns_string(&text);
                let plain_text_type = ns_string("public.utf8-plain-text");
                let _: () = msg_send![pb, setString:str_obj forType:plain_text_type];
            }
        }
    }

    pub fn trigger_purge(&mut self) {
        static IS_PURGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if IS_PURGING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }

        unsafe {
            set_item_title(self.item_purge, "⏳ Purging Inactive Memory...");
            let _: () = msg_send![self.item_purge, setEnabled: 0isize];
        }

        std::thread::spawn(move || {
            let freed = crate::purge::purge_memory();
            dispatch_to_main(move || {
                if let Some(tray_arc) = SHARED_TRAY.get() {
                    let mut tray = tray_arc.lock().unwrap();
                    tray.on_purge_finished(freed);
                }
                IS_PURGING.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        });
    }

    pub fn on_purge_finished(&mut self, freed_bytes: u64) {
        let msg = if freed_bytes > (100 * 1024 * 1024) {
            format!(
                "✓ Purged! (+{:.1} GB Free)",
                freed_bytes as f64 / 1024.0 / 1024.0 / 1024.0
            )
        } else {
            "✓ Purged! (Cache Cleared)".to_string()
        };

        unsafe {
            set_item_title(self.item_purge, &msg);
        }

        // Trigger immediate sampling to update all metrics and title right away
        let mut collector = crate::metrics::Collector::new();
        let m = collector.sample(200);
        self.update_metrics(m);

        // Reset title after 3 seconds
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            dispatch_to_main(|| {
                if let Some(tray_arc) = SHARED_TRAY.get() {
                    let tray = tray_arc.lock().unwrap();
                    unsafe {
                        set_item_title(tray.item_purge, "🧹 Purge Inactive Memory");
                        let _: () = msg_send![tray.item_purge, setEnabled: 1isize];
                    }
                }
            });
        });
    }

    fn update_checkmarks(&self) {
        unsafe {
            // Style checkmarks
            let is_compact = self.config.style == DisplayStyle::Compact;
            let is_icons = self.config.style == DisplayStyle::WithIcons;
            let is_minimal = self.config.style == DisplayStyle::Minimal;
            let is_detailed = self.config.style == DisplayStyle::Detailed;

            set_check(self.item_style_compact, is_compact);
            set_check(self.item_style_icons, is_icons);
            set_check(self.item_style_minimal, is_minimal);
            set_check(self.item_style_detailed, is_detailed);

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

    pub fn toggle_launch_at_login(&mut self) {
        if let Err(e) = crate::autostart::toggle() {
            eprintln!("Failed to toggle launch at login: {e}");
        }
        self.update_checkmarks();
    }
}

unsafe fn set_check(item: Id, checked: bool) {
    let state: isize = if checked { 1 } else { 0 };
    let _: () = msg_send![item, setState: state];
}

unsafe fn set_item_title(item: Id, text: &str) {
    let title = ns_string(text);
    let _: () = msg_send![item, setTitle: title];
}

unsafe fn add_separator(menu: Id) {
    let item_cls = Class::get("NSMenuItem").unwrap();
    let sep: Id = msg_send![item_cls, separatorItem];
    let _: () = msg_send![menu, addItem: sep];
}

unsafe fn add_section_header(menu: Id, title: &str) -> Id {
    let item_cls = Class::get("NSMenuItem").unwrap();
    let item: Id = msg_send![item_cls, alloc];
    let empty_key = ns_string("");
    let ns_t = ns_string(title);
    let item: Id = msg_send![item, initWithTitle:ns_t action:NIL keyEquivalent:empty_key];
    let _: () = msg_send![item, setEnabled: 0isize]; // Disabled title style
    let _: () = msg_send![menu, addItem: item];
    item
}

unsafe fn add_info_item(menu: Id, title: &str) -> Id {
    let item_cls = Class::get("NSMenuItem").unwrap();
    let item: Id = msg_send![item_cls, alloc];
    let empty_key = ns_string("");
    let ns_t = ns_string(title);
    let item: Id = msg_send![item, initWithTitle:ns_t action:NIL keyEquivalent:empty_key];
    let _: () = msg_send![item, setEnabled: 0isize]; // Clean read-only format
    let _: () = msg_send![menu, addItem: item];
    item
}

unsafe fn add_action_item(menu: Id, handler: Id, title: &str, tag: isize) -> Id {
    let item_cls = Class::get("NSMenuItem").unwrap();
    let item: Id = msg_send![item_cls, alloc];
    let empty_key = ns_string("");
    let ns_t = ns_string(title);
    let item: Id = msg_send![item, initWithTitle:ns_t action:sel!(menuAction:) keyEquivalent:empty_key];
    let _: () = msg_send![item, setTarget: handler];
    let _: () = msg_send![item, setTag: tag];
    let _: () = msg_send![item, setEnabled: 1isize];
    let _: () = msg_send![menu, addItem: item];
    item
}

fn register_action_handler_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let superclass = Class::get("NSObject").expect("NSObject class");
        let mut decl = ClassDecl::new("MacMonActionHandler", superclass).unwrap();
        unsafe {
            decl.add_method(
                sel!(menuAction:),
                on_menu_action as extern "C" fn(&Object, Sel, Id),
            );
        }
        decl.register();
    });
}

extern "C" fn on_menu_action(_this: &Object, _cmd: Sel, sender: Id) {
    unsafe {
        let tag: isize = msg_send![sender, tag];
        if let Some(tray_arc) = SHARED_TRAY.get() {
            let mut tray = tray_arc.lock().unwrap();
            match tag {
                TAG_STYLE_COMPACT => tray.set_style(DisplayStyle::Compact),
                TAG_STYLE_ICONS => tray.set_style(DisplayStyle::WithIcons),
                TAG_STYLE_MINIMAL => tray.set_style(DisplayStyle::Minimal),
                TAG_STYLE_DETAILED => tray.set_style(DisplayStyle::Detailed),
                TAG_INTERVAL_1S => tray.set_interval(1),
                TAG_INTERVAL_2S => tray.set_interval(2),
                TAG_INTERVAL_3S => tray.set_interval(3),
                TAG_INTERVAL_5S => tray.set_interval(5),
                TAG_COPY_STATS => tray.copy_stats_to_clipboard(),
                TAG_PURGE_MEMORY => tray.trigger_purge(),
                TAG_LAUNCH_AT_LOGIN => tray.toggle_launch_at_login(),
                _ => {}
            }
        }
    }
}

/// Ensures that the macOS application icon is cleanly recognized and registered with NSApplication.
pub fn setup_app_icon() -> bool {
    unsafe {
        let app_cls = match Class::get("NSApplication") {
            Some(cls) => cls,
            None => return false,
        };
        let app: Id = msg_send![app_cls, sharedApplication];

        let image_cls = match Class::get("NSImage") {
            Some(cls) => cls,
            None => return false,
        };

        let icon_name = ns_string("AppIcon");
        let mut icon: Id = msg_send![image_cls, imageNamed: icon_name];

        if icon == NIL {
            // Try loading from main bundle resources
            if let Some(bundle_cls) = Class::get("NSBundle") {
                let bundle: Id = msg_send![bundle_cls, mainBundle];
                let ext = ns_string("icns");
                let path: Id = msg_send![bundle, pathForResource: icon_name ofType: ext];
                if path != NIL {
                    let alloc_img: Id = msg_send![image_cls, alloc];
                    icon = msg_send![alloc_img, initWithContentsOfFile: path];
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
                let ns_path = ns_string(&path_str);
                let alloc_img: Id = msg_send![image_cls, alloc];
                icon = msg_send![alloc_img, initWithContentsOfFile: ns_path];
            }
        }

        if icon == NIL {
            // Fallback for dev / cargo run from workspace
            for candidate in ["resources/AppIcon.icns", "AppIcon.icns"] {
                if std::path::Path::new(candidate).exists() {
                    let path_str = ns_string(candidate);
                    let alloc_img: Id = msg_send![image_cls, alloc];
                    icon = msg_send![alloc_img, initWithContentsOfFile: path_str];
                    if icon != NIL {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
