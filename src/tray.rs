#![allow(unexpected_cfgs)]

use crate::config::{AppConfig, DisplayStyle};
use crate::metrics::SystemMetrics;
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
    pub item_cpu_temp: Id,
    pub item_cpu_load: Id,
    pub item_cpu_tiers: Id,
    pub item_power: Id,
    pub item_ram: Id,
    pub item_pressure: Id,
    pub item_swap: Id,
    pub item_purge: Id,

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

            // 1. Status Item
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

            // 2. Menu
            let menu_cls = Class::get("NSMenu").unwrap();
            let item_cls = Class::get("NSMenuItem").unwrap();

            let menu: Id = msg_send![menu_cls, alloc];
            let menu: Id = msg_send![menu, init];
            let _: () = msg_send![menu, setAutoenablesItems: 0isize]; // NO

            let empty_key = ns_string("");

            // Header Item
            let header: Id = msg_send![item_cls, alloc];
            let header_title = ns_string(" Mac System Monitor");
            let header: Id = msg_send![header, initWithTitle:header_title action:NIL keyEquivalent:empty_key];
            let _: () = msg_send![header, setEnabled: 0isize]; // Disabled title style
            let _: () = msg_send![menu, addItem: header];

            let sep: Id = msg_send![item_cls, separatorItem];
            let _: () = msg_send![menu, addItem: sep];

            // CPU Section
            let item_cpu_temp = add_info_item(menu, "🌡 CPU Temp: --");
            let item_cpu_load = add_info_item(menu, "⚡ CPU Load: --");
            let item_cpu_tiers = add_info_item(menu, "   P-Cores: -- | E-Cores: --");
            let item_power = add_info_item(menu, "⚡ Power: --");

            let sep: Id = msg_send![item_cls, separatorItem];
            let _: () = msg_send![menu, addItem: sep];

            // Memory Section
            let item_ram = add_info_item(menu, "🧠 RAM: --");
            let item_pressure = add_info_item(menu, "📈 Memory Pressure: --");
            let item_swap = add_info_item(menu, "💾 Swap: --");

            // Purge Memory Action
            let item_purge = add_action_item(
                menu,
                handler,
                "🧹 Purge Inactive Memory",
                TAG_PURGE_MEMORY,
            );

            let sep: Id = msg_send![item_cls, separatorItem];
            let _: () = msg_send![menu, addItem: sep];

            // Quick Copy Action
            let copy_item: Id = msg_send![item_cls, alloc];
            let copy_title = ns_string("📋 Copy Stats to Clipboard");
            let copy_item: Id = msg_send![copy_item, initWithTitle:copy_title action:sel!(menuAction:) keyEquivalent:empty_key];
            let _: () = msg_send![copy_item, setTarget: handler];
            let _: () = msg_send![copy_item, setTag: TAG_COPY_STATS];
            let _: () = msg_send![copy_item, setEnabled: 1isize];
            let _: () = msg_send![menu, addItem: copy_item];

            let sep: Id = msg_send![item_cls, separatorItem];
            let _: () = msg_send![menu, addItem: sep];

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

            let sep: Id = msg_send![item_cls, separatorItem];
            let _: () = msg_send![menu, addItem: sep];

            // Launch at Login
            let item_launch_at_login = add_action_item(
                menu,
                handler,
                "Launch at Login",
                TAG_LAUNCH_AT_LOGIN,
            );

            let sep: Id = msg_send![item_cls, separatorItem];
            let _: () = msg_send![menu, addItem: sep];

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

                item_cpu_temp,
                item_cpu_load,
                item_cpu_tiers,
                item_power,
                item_ram,
                item_pressure,
                item_swap,
                item_purge,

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
            let title = m.format_title(self.config.style);
            let ns_title = ns_string(&title);
            let _: () = msg_send![self.status_button, setTitle: ns_title];

            // CPU Temp
            let temp_str = match (m.cpu_temp, m.gpu_temp) {
                (Some(c), Some(g)) => {
                    format!("🌡 CPU Temp:       {:.1} °C  (GPU: {:.1} °C)", c, g)
                }
                (Some(c), None) => format!("🌡 CPU Temp:       {:.1} °C", c),
                _ => "🌡 CPU Temp:       --".to_string(),
            };
            set_item_title(self.item_cpu_temp, &temp_str);

            // CPU Load
            let load_str = format!("⚡ CPU Load:       {:.1}%", m.cpu_load_pct);
            set_item_title(self.item_cpu_load, &load_str);

            // Tiers breakdown
            let tiers_str = if !m.tiers.is_empty() {
                let mut parts = Vec::new();
                for t in &m.tiers {
                    let freq_ghz = t.freq_mhz as f64 / 1000.0;
                    parts.push(format!("{}-Cores: {:.1}% @ {:.2} GHz", t.label, t.load_pct, freq_ghz));
                }
                format!("   {}", parts.join(" | "))
            } else {
                "   Cores: active".to_string()
            };
            set_item_title(self.item_cpu_tiers, &tiers_str);

            // Power
            let power_str = format!(
                "⚡ Power:          CPU {:.2} W | SoC {:.2} W",
                m.cpu_power_w, m.soc_power_w
            );
            set_item_title(self.item_power, &power_str);

            // RAM
            let ram_str = format!(
                "🧠 RAM:            {:.2} GB / {:.2} GB ({:.1}%)",
                m.ram_used_gb(),
                m.ram_total_gb(),
                m.ram_pct()
            );
            set_item_title(self.item_ram, &ram_str);

            // Memory Pressure
            let pressure_str = match m.memory_pressure_pct {
                Some(p) => {
                    let level = if p < 40 {
                        "Normal"
                    } else if p < 70 {
                        "Warning"
                    } else {
                        "Critical"
                    };
                    format!("📈 Pressure:       {}% ({})", p, level)
                }
                None => "📈 Pressure:       Normal".to_string(),
            };
            set_item_title(self.item_pressure, &pressure_str);

            // Swap
            let swap_str = format!(
                "💾 Swap:           {:.0} MB / {:.0} MB ({:.0}%)",
                m.swap_used_mb(),
                m.swap_total_mb(),
                if m.swap_total_bytes > 0 {
                    (m.swap_used_bytes as f64 / m.swap_total_bytes as f64) * 100.0
                } else {
                    0.0
                }
            );
            set_item_title(self.item_swap, &swap_str);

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
            let text = format!(
                "--- MacMon Telemetry ---\n\
                 CPU Temp: {:.1} °C (GPU: {:.1} °C)\n\
                 CPU Load: {:.1}%\n\
                 Power: CPU {:.2} W | SoC {:.2} W\n\
                 RAM: {:.2} GB / {:.2} GB ({:.1}%)\n\
                 Swap: {:.0} MB / {:.0} MB\n\
                 Pressure: {}%\n",
                m.cpu_temp.unwrap_or(0.0),
                m.gpu_temp.unwrap_or(0.0),
                m.cpu_load_pct,
                m.cpu_power_w,
                m.soc_power_w,
                m.ram_used_gb(),
                m.ram_total_gb(),
                m.ram_pct(),
                m.swap_used_mb(),
                m.swap_total_mb(),
                m.memory_pressure_pct.unwrap_or(0),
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
}
