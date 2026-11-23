//! Native macOS AppKit / CoreGraphics Retina graphical rendering engine for MacMon v2.0.0.
//!
//! Provides:
//! - Strict Objective-C autorelease hygiene (`with_autorelease_pool`, `ns_string_auto`, `ns_font`, `ThemeColors`)
//! - Self-contained view-model contract (`DashboardSnapshot` & friends)
//! - Pure unit-tested chart/layout/geometry math (`normalize_series`, `compute_memory_segments`,
//!   `compute_core_bar_layout`, `thermal_level`, `card_height`)
//! - 5 custom native Retina `NSView` cards (`create_card_view`, `update_card_frame`, `invalidate_card_view`)
//! - Retina template menu bar mini-graph widget (`render_menubar_widget_image`)
//! - Offscreen 2x Retina Dark/Light Aqua PNG preview renderer (`render_dashboard_preview_png`)

#![allow(dead_code, unused_imports)]

pub mod cards;
pub mod hud;
pub mod layout;
pub mod menubar;
pub mod model;
pub mod objc_helpers;
pub mod preview;

pub use cards::{create_card_view, invalidate_card_view, update_card_frame};
pub use hud::{render_hud_preview_png, FloatingHud, HUD_HEIGHT, HUD_WIDTH};
pub use layout::{
    card_height, compute_auto_range, compute_core_bar_layout, compute_forecast_temp_range,
    compute_memory_segments, compute_power_range, compute_rate_range, compute_temp_range,
    has_forecast_temp_chart, normalize_series, pressure_level, thermal_fill_ratio, thermal_level,
    visible_cards, ChartRange, CoreBarRect, MemorySegments, Point, PressureLevel, Rect,
    ThermalLevel, CARD_WIDTH,
};
pub use menubar::{
    render_menubar_widget_image, render_menubar_widget_image_with_contrast, MENUBAR_WIDGET_H,
    MENUBAR_WIDGET_W,
};
pub use model::{
    format_mem_short, format_minutes_short, format_rate_compact, format_sleep_duration_compact,
    format_swap_mb, format_uptime, format_wakeups_compact, format_watts_compact,
    ActivitySnapshot, AnomalyBadgeSnapshot, BatteryHealthSnapshot, BatteryVampireSnapshot,
    CardKind, CoreSample, DashboardSnapshot, DiagnosticsSnapshot, FanSample,
    ForecastMetricSummary, ForecastSnapshot, ForecastTimelineSeries, HistorySeries, MemorySnapshot,
    ProcessSample, RenderVisibility, SensorSample, SleepBlockerSnapshot, SleepDrainSnapshot,
    TempScale, ThemeStyle, VampireProcessSnapshot,
};
pub use objc_helpers::{
    ns_font, ns_string_auto, with_autorelease_pool, Id, LineStyle, NSPoint, NSRect, NSSize,
    TextAlign, ThemeColors, FONT_WEIGHT_BOLD, FONT_WEIGHT_MEDIUM, FONT_WEIGHT_REGULAR,
    FONT_WEIGHT_SEMIBOLD, NIL,
};
pub use preview::{render_dashboard_preview_png, render_menubar_widget_preview_png};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_temp_scale_conversion_and_formatting() {
        assert!((TempScale::Celsius.convert(45.0) - 45.0).abs() < 1e-4);
        assert!((TempScale::Fahrenheit.convert(0.0) - 32.0).abs() < 1e-4);
        assert!((TempScale::Fahrenheit.convert(100.0) - 212.0).abs() < 1e-4);
        assert_eq!(TempScale::Celsius.format_temp(45.2), "45.2°C");
        assert_eq!(TempScale::Fahrenheit.format_temp(50.0), "122.0°F");
    }

    #[test]
    fn test_normalize_series_fixed_percent_range() {
        let plot = Rect::new(10.0, 20.0, 100.0, 50.0);
        let pts = normalize_series(&[0.0, 50.0, 100.0], plot, ChartRange::PERCENT);
        assert_eq!(pts.len(), 3);
        // 0% -> bottom (y = 70), 50% -> mid (y = 45), 100% -> top (y = 20)
        assert!((pts[0].x - 10.0).abs() < 1e-6);
        assert!((pts[0].y - 70.0).abs() < 1e-6);
        assert!((pts[1].x - 60.0).abs() < 1e-6);
        assert!((pts[1].y - 45.0).abs() < 1e-6);
        assert!((pts[2].x - 110.0).abs() < 1e-6);
        assert!((pts[2].y - 20.0).abs() < 1e-6);
    }

    #[test]
    fn test_normalize_series_edge_cases() {
        let plot = Rect::new(0.0, 0.0, 100.0, 40.0);
        assert!(normalize_series(&[], plot, ChartRange::PERCENT).is_empty());

        // Single sample becomes a crisp horizontal span across plot
        let single = normalize_series(&[50.0], plot, ChartRange::PERCENT);
        assert_eq!(single.len(), 2);
        assert!((single[0].x - 0.0).abs() < 1e-6);
        assert!((single[1].x - 100.0).abs() < 1e-6);
        assert!((single[0].y - 20.0).abs() < 1e-6);

        // NaN / Inf / out-of-range values never produce NaN coordinates
        let weird = normalize_series(
            &[f32::NAN, -50.0, 250.0, f32::INFINITY],
            plot,
            ChartRange::PERCENT,
        );
        assert_eq!(weird.len(), 4);
        for p in weird {
            assert!(p.x.is_finite() && p.y.is_finite());
            assert!(p.y >= plot.y && p.y <= plot.bottom());
        }
    }

    #[test]
    fn test_auto_scaling_ranges() {
        let power_low = compute_power_range(&[2.0, 4.0, 5.0]);
        assert_eq!(power_low.min, 0.0);
        assert!((power_low.max - 10.0).abs() < 1e-4);

        let power_high = compute_power_range(&[5.0, 20.0]);
        assert!((power_high.max - 23.0).abs() < 1e-3);

        let rate_idle = compute_rate_range(&[0.0, 128.0], &[64.0]);
        assert_eq!(rate_idle.min, 0.0);
        assert!((rate_idle.max - 1024.0).abs() < 1e-3);

        let temp_r = compute_temp_range(&[42.0, 58.0], &[38.0, 44.0]);
        assert!(temp_r.min <= 35.0);
        assert!(temp_r.max >= 65.0);
        assert!(temp_r.max - temp_r.min >= 25.0);
    }

    #[test]
    fn test_memory_segments_sum_cleanly_without_overflow_or_nan() {
        let mem = MemorySnapshot {
            ram_used_gb: 9.6,
            ram_total_gb: 16.0,
            ram_pct: 60.0,
            pressure_pct: Some(24),
            wired_gb: 2.8,
            active_gb: 5.3,
            compressed_gb: 1.5,
            free_gb: 6.4,
            ..Default::default()
        };
        let segs = compute_memory_segments(&mem, 296.0);
        assert!((segs.total() - 296.0).abs() < 1e-6);
        assert!(segs.wired_w > 0.0 && segs.active_w > segs.wired_w);
        assert!(segs.compressed_w > 0.0 && segs.free_w > 0.0);

        // Degenerate / NaN / zero inputs
        let bad = MemorySnapshot {
            ram_used_gb: f64::NAN,
            ram_total_gb: 0.0,
            ram_pct: f32::INFINITY,
            wired_gb: -1.0,
            active_gb: f64::NAN,
            compressed_gb: f64::INFINITY,
            free_gb: -5.0,
            ..Default::default()
        };
        let bad_segs = compute_memory_segments(&bad, 296.0);
        assert!(bad_segs.wired_w.is_finite() && bad_segs.free_w.is_finite());
        assert!((bad_segs.total() - 296.0).abs() < 1e-6);

        // Fallback when VM details are zero but total/used are populated
        let fallback = MemorySnapshot {
            ram_used_gb: 8.0,
            ram_total_gb: 16.0,
            ram_pct: 50.0,
            ..Default::default()
        };
        let fb_segs = compute_memory_segments(&fallback, 200.0);
        assert!((fb_segs.active_w - 100.0).abs() < 1e-6);
        assert!((fb_segs.free_w - 100.0).abs() < 1e-6);
    }

    #[test]
    fn test_per_core_bar_layout_for_8_10_12_16_24_cores() {
        for &count in &[8usize, 10, 12, 16, 24] {
            let e_cnt = count / 2;
            let cores: Vec<CoreSample> = (0..count)
                .map(|i| {
                    let is_e = i < e_cnt;
                    CoreSample {
                        label: if is_e {
                            format!("E{}", i)
                        } else {
                            format!("P{}", i - e_cnt)
                        },
                        tier: if is_e { "E".into() } else { "P".into() },
                        load_pct: 25.0,
                        freq_mhz: 2800,
                    }
                })
                .collect();

            let (rects, total_h) = compute_core_bar_layout(&cores, 20.0, 100.0, 296.0);
            assert_eq!(rects.len(), count);
            assert!(total_h > 0.0);

            if count <= 12 {
                // Single row
                assert!((total_h - layout::CORE_ROW_HEIGHT).abs() < 1e-6);
            } else {
                // Multi-row (2 rows for 16 and 24)
                assert!(total_h > layout::CORE_ROW_HEIGHT * 1.9);
            }

            // Every column stays cleanly inside `[20.0 .. 316.0]` and never overlaps horizontally in its row
            for (i, r) in rects.iter().enumerate() {
                assert!(
                    r.column_rect.x >= 19.9 && r.column_rect.right() <= 316.5,
                    "core {} out of bounds for count={}: {:?}",
                    i,
                    count,
                    r.column_rect
                );
                if i > 0 && (rects[i - 1].column_rect.y - r.column_rect.y).abs() < 1.0 {
                    assert!(
                        rects[i - 1].column_rect.right() <= r.column_rect.x + 0.01,
                        "horizontal overlap between core {} and {} for count={}",
                        i - 1,
                        i,
                        count
                    );
                }
            }
        }
    }

    #[test]
    fn test_thermal_color_stops_and_fill_ratio() {
        assert_eq!(thermal_level(32.0), ThermalLevel::Cool);
        assert_eq!(thermal_level(54.9), ThermalLevel::Cool);
        assert_eq!(thermal_level(55.0), ThermalLevel::Warm);
        assert_eq!(thermal_level(74.9), ThermalLevel::Warm);
        assert_eq!(thermal_level(75.0), ThermalLevel::Hot);
        assert_eq!(thermal_level(89.9), ThermalLevel::Hot);
        assert_eq!(thermal_level(90.0), ThermalLevel::Critical);
        assert_eq!(thermal_level(105.0), ThermalLevel::Critical);

        assert!(thermal_fill_ratio(20.0) >= 0.06);
        assert!(thermal_fill_ratio(62.5) > 0.45 && thermal_fill_ratio(62.5) < 0.55);
        assert!((thermal_fill_ratio(110.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_dynamic_card_heights_respond_to_visibility_and_sensors() {
        let mut snap = DashboardSnapshot::sample_apple_m4();
        let cpu_full = card_height(CardKind::Cpu, &snap);
        let therm_full = card_height(CardKind::Thermal, &snap);
        let mem_full = card_height(CardKind::Memory, &snap);
        let act_full = card_height(CardKind::Activity, &snap);

        // Hiding charts shrinks CPU, Thermal, Memory, and Activity cards
        snap.visibility.show_charts = false;
        assert!(card_height(CardKind::Cpu, &snap) < cpu_full);
        assert!(card_height(CardKind::Thermal, &snap) < therm_full);
        assert!(card_height(CardKind::Memory, &snap) < mem_full);
        assert!(card_height(CardKind::Activity, &snap) < act_full);

        // Hiding per-core bars shrinks CPU card further
        let cpu_no_chart = card_height(CardKind::Cpu, &snap);
        snap.visibility.show_per_core = false;
        assert!(card_height(CardKind::Cpu, &snap) < cpu_no_chart);

        // Hiding whole sections drops height to 0
        snap.visibility.show_thermals = false;
        snap.visibility.show_memory = false;
        snap.visibility.show_activity = false;
        snap.visibility.show_processes = false;
        assert_eq!(card_height(CardKind::Thermal, &snap), 0.0);
        assert_eq!(card_height(CardKind::Memory, &snap), 0.0);
        assert_eq!(card_height(CardKind::Activity, &snap), 0.0);
        assert_eq!(card_height(CardKind::Processes, &snap), 0.0);

        // Activity card expands cleanly when extended battery details are present
        snap.visibility.show_activity = true;
        let act_with_bat = card_height(CardKind::Activity, &snap);
        snap.activity.battery_details = None;
        let act_no_bat = card_height(CardKind::Activity, &snap);
        assert!(act_with_bat > act_no_bat);

        // Processes card responds cleanly to row count
        snap.visibility.show_processes = true;
        let proc_5 = card_height(CardKind::Processes, &snap);
        snap.top_cpu_processes.truncate(2);
        snap.top_ram_processes.truncate(2);
        let proc_2 = card_height(CardKind::Processes, &snap);
        assert!(proc_5 > proc_2);

        // Thermal card scales cleanly with sensor count
        snap.visibility.show_thermals = true;
        snap.sensors.truncate(2);
        let h_2 = card_height(CardKind::Thermal, &snap);
        snap.sensors = DashboardSnapshot::sample_apple_m4().sensors; // 6 sensors (3 rows)
        let h_6 = card_height(CardKind::Thermal, &snap);
        assert!(h_6 > h_2);
    }

    #[test]
    fn test_card_view_lifecycle_update_and_invalidate() {
        let mut snap = DashboardSnapshot::sample_apple_m4();
        let shared = std::sync::Arc::new(std::sync::Mutex::new(snap.clone()));

        with_autorelease_pool(|| unsafe {
            let cpu_view = create_card_view(CardKind::Cpu, std::sync::Arc::clone(&shared));
            assert!(!cpu_view.is_null());
            let initial_frame: NSRect = msg_send![cpu_view, frame];
            assert!((initial_frame.size.width - CARD_WIDTH).abs() < 0.5);
            assert!((initial_frame.size.height - card_height(CardKind::Cpu, &snap)).abs() < 0.5);

            // Shrink by hiding charts and verify update_card_frame updates height cleanly
            snap.visibility.show_charts = false;
            *shared.lock().unwrap() = snap.clone();
            update_card_frame(cpu_view, &snap);
            invalidate_card_view(cpu_view);

            let updated_frame: NSRect = msg_send![cpu_view, frame];
            assert!(updated_frame.size.height < initial_frame.size.height);
            assert!((updated_frame.size.height - card_height(CardKind::Cpu, &snap)).abs() < 0.5);
        });
    }

    #[test]
    fn test_card_view_stretches_with_wider_menu_and_preserves_width() {
        let mut snap = DashboardSnapshot::sample_apple_m4();
        let shared = std::sync::Arc::new(std::sync::Mutex::new(snap.clone()));

        with_autorelease_pool(|| unsafe {
            let app_cls = objc::runtime::Class::get("NSApplication").expect("NSApplication");
            let _: Id = msg_send![app_cls, sharedApplication];

            let menu_cls = objc::runtime::Class::get("NSMenu").expect("NSMenu");
            let item_cls = objc::runtime::Class::get("NSMenuItem").expect("NSMenuItem");

            let menu: Id = msg_send![menu_cls, alloc];
            let menu: Id = msg_send![menu, init];
            let menu: Id = msg_send![menu, autorelease];

            let cpu_view = create_card_view(CardKind::Cpu, std::sync::Arc::clone(&shared));
            let mask: usize = msg_send![cpu_view, autoresizingMask];
            assert_eq!(mask, 2, "card view must have NSViewWidthSizable autoresizingMask");

            let empty = ns_string_auto("");
            let item: Id = msg_send![item_cls, alloc];
            let item: Id = msg_send![item, initWithTitle:empty action:NIL keyEquivalent:empty];
            let item: Id = msg_send![item, autorelease];
            let _: () = msg_send![item, setView: cpu_view];
            let _: () = msg_send![menu, addItem: item];

            let superview: Id = msg_send![cpu_view, superview];
            assert!(!superview.is_null());

            // Simulate AppKit widening NSMenuItemViewer to match a wider menu (e.g. 400pt)
            let super_frame: NSRect = msg_send![superview, frame];
            let _: () = msg_send![
                superview,
                setFrameSize: NSSize {
                    width: 400.0,
                    height: super_frame.size.height,
                }
            ];

            let stretched: NSRect = msg_send![cpu_view, frame];
            assert!(
                (stretched.size.width - 400.0).abs() < 0.5,
                "card view should stretch with NSMenuItemViewer, got {}",
                stretched.size.width
            );

            // Calling update_card_frame with unchanged height OR changed height must NOT snap width back to 336
            update_card_frame(cpu_view, &snap);
            let after_same: NSRect = msg_send![cpu_view, frame];
            assert!((after_same.size.width - 400.0).abs() < 0.5);

            snap.visibility.show_charts = false;
            *shared.lock().unwrap() = snap.clone();
            update_card_frame(cpu_view, &snap);
            let after_resize: NSRect = msg_send![cpu_view, frame];
            assert!((after_resize.size.width - 400.0).abs() < 0.5);
            assert!((after_resize.size.height - card_height(CardKind::Cpu, &snap)).abs() < 0.5);
        });
    }

    #[test]
    fn test_autorelease_pool_and_menubar_widget_rendering() {
        // Smoke-test repeated allocations inside autorelease pool (no crashes or leaks)
        let snap = DashboardSnapshot::sample_apple_m4();
        for _ in 0..20 {
            with_autorelease_pool(|| unsafe {
                let s = ns_string_auto("MacMon v2.0.0 49°C");
                assert!(!s.is_null());
                let font = ns_font(12.0, FONT_WEIGHT_MEDIUM, true);
                assert!(!font.is_null());
                let img = render_menubar_widget_image(
                    &snap.history.cpu_load,
                    snap.cpu_load_pct,
                    snap.memory.ram_pct,
                );
                assert!(!img.is_null());
                let is_template: objc::runtime::BOOL = msg_send![img, isTemplate];
                assert_eq!(is_template, objc::runtime::YES);
                let size: NSSize = msg_send![img, size];
                assert!((size.width - MENUBAR_WIDGET_W).abs() < 0.1);
                assert!((size.height - MENUBAR_WIDGET_H).abs() < 0.1);
            });
        }
    }

    #[test]
    fn test_render_dark_and_light_dashboard_previews_png() {
        let snap = DashboardSnapshot::sample_apple_m4();

        // Save to env-specified directory if set, otherwise system temp dir
        let out_dir = std::env::var("MACMON_PREVIEW_OUT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("macmon_v2_graphics_previews"));

        let dark_path = out_dir.join("dashboard_dark.png");
        let light_path = out_dir.join("dashboard_light.png");
        let widget_path = out_dir.join("menubar_widget.png");

        render_dashboard_preview_png(&snap, true, &dark_path)
            .expect("Dark Mode preview PNG should render cleanly");
        render_dashboard_preview_png(&snap, false, &light_path)
            .expect("Light Mode preview PNG should render cleanly");
        render_menubar_widget_preview_png(
            &snap.history.cpu_load,
            snap.cpu_load_pct,
            snap.memory.ram_pct,
            &widget_path,
        )
        .expect("Menu bar widget preview PNG should render cleanly");

        let dark_bytes = std::fs::read(&dark_path).expect("read dark PNG");
        let light_bytes = std::fs::read(&light_path).expect("read light PNG");
        let widget_bytes = std::fs::read(&widget_path).expect("read widget PNG");

        // Verify valid PNG magic header and substantial non-empty image size
        let png_magic = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        assert!(dark_bytes.starts_with(&png_magic));
        assert!(light_bytes.starts_with(&png_magic));
        assert!(widget_bytes.starts_with(&png_magic));
        assert!(dark_bytes.len() > 10_000, "dark PNG unexpectedly small: {}", dark_bytes.len());
        assert!(light_bytes.len() > 10_000, "light PNG unexpectedly small: {}", light_bytes.len());

        // Verify Floating HUD Dark & Light PNG previews render cleanly
        let hud_dark_path = out_dir.join("hud_dark.png");
        let hud_light_path = out_dir.join("hud_light.png");
        render_hud_preview_png(&snap, true, &hud_dark_path).expect("HUD dark PNG");
        render_hud_preview_png(&snap, false, &hud_light_path).expect("HUD light PNG");
        let hd = std::fs::read(&hud_dark_path).unwrap();
        let hl = std::fs::read(&hud_light_path).unwrap();
        assert!(hd.starts_with(&png_magic) && hd.len() > 5_000);
        assert!(hl.starts_with(&png_magic) && hl.len() > 5_000);
    }

    fn noop_hud_close() {}
    fn noop_hud_move(_x: i32, _y: i32) {}

    #[test]
    fn test_floating_hud_lifecycle() {
        let snap = DashboardSnapshot::sample_apple_m4();
        let shared = std::sync::Arc::new(std::sync::Mutex::new(snap));
        with_autorelease_pool(|| unsafe {
            let app_cls = objc::runtime::Class::get("NSApplication").expect("NSApplication");
            let _: Id = msg_send![app_cls, sharedApplication];

            // Verify off-screen saved coordinates clamp back onto screen, and valid coords preserve
            let fallback_pt = hud::resolve_hud_origin((Some(-50_000), Some(-50_000)));
            assert!(fallback_pt.x.is_finite() && fallback_pt.y.is_finite());

            // Verify NSVisualEffectView + MacMonHudView vibrancy hierarchy & redraw invalidation
            let (vef, hud_view) =
                hud::create_hud_content_hierarchy(std::sync::Arc::clone(&shared), noop_hud_close);
            assert!(!vef.is_null() && !hud_view.is_null());
            let bounds: NSRect = msg_send![hud_view, bounds];
            assert!((bounds.size.width - HUD_WIDTH).abs() < 0.5);
            assert!((bounds.size.height - HUD_HEIGHT).abs() < 0.5);
            objc_helpers::set_view_needs_display(hud_view);

            // Only instantiate NSPanel when running on the main thread (AppKit enforces main-thread NSWindow)
            let thread_cls = objc::runtime::Class::get("NSThread").expect("NSThread");
            let is_main: objc::runtime::BOOL = msg_send![thread_cls, isMainThread];
            if is_main == objc::runtime::YES {
                let mut hud = FloatingHud::new(shared, noop_hud_close, noop_hud_move);
                assert!(!hud.is_visible());
                hud.show((Some(120), Some(120)));
                hud.invalidate();
                hud.hide();
                assert!(!hud.is_visible());
            }
        });
    }

    #[test]
    fn test_high_contrast_theme_tokens_and_menubar_widget() {
        let snap = DashboardSnapshot::sample_apple_m4();
        assert!(snap.high_contrast_borders);

        with_autorelease_pool(|| unsafe {
            let std_theme = ThemeColors::for_contrast(false);
            let hc_theme = ThemeColors::for_contrast(true);

            assert!(!std_theme.high_contrast);
            assert!(hc_theme.high_contrast);
            assert!(hc_theme.card_border_w > std_theme.card_border_w);
            assert!(hc_theme.sub_border_w > std_theme.sub_border_w);
            assert!(hc_theme.pill_border_w > std_theme.pill_border_w);
            assert!(hc_theme.pill_border_alpha > std_theme.pill_border_alpha);
            assert!(hc_theme.hud_border_w > std_theme.hud_border_w);

            let img_hc = render_menubar_widget_image_with_contrast(
                &snap.history.cpu_load,
                snap.cpu_load_pct,
                snap.memory.ram_pct,
                true,
            );
            assert!(!img_hc.is_null());
            let size: NSSize = msg_send![img_hc, size];
            assert!((size.width - MENUBAR_WIDGET_W).abs() < 0.1);
            assert!((size.height - MENUBAR_WIDGET_H).abs() < 0.1);
        });
    }

    #[test]
    fn test_grayscale_theme_and_line_styles() {
        assert_eq!(ThemeStyle::default(), ThemeStyle::Default);
        assert!(LineStyle::Solid.dash_pattern().is_empty());
        assert_ne!(LineStyle::Dashed.dash_pattern(), LineStyle::Dotted.dash_pattern());
        assert_ne!(LineStyle::DashDot.dash_pattern(), LineStyle::Dashed.dash_pattern());

        let mut snap = DashboardSnapshot::sample_apple_m4();
        assert_eq!(snap.theme_style, ThemeStyle::Default);
        snap.theme_style = ThemeStyle::Grayscale;

        with_autorelease_pool(|| {
            let color_theme = ThemeColors::for_options(true, false);
            let gray_theme = ThemeColors::for_options(true, true);
            assert!(!color_theme.grayscale);
            assert!(gray_theme.grayscale);
        });

        let out_dir = std::env::var("MACMON_PREVIEW_OUT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("macmon_v2_graphics_previews"));
        let gray_dark = out_dir.join("dashboard_grayscale_dark.png");
        let gray_light = out_dir.join("dashboard_grayscale_light.png");
        let hud_gray_dark = out_dir.join("hud_grayscale_dark.png");
        let hud_gray_light = out_dir.join("hud_grayscale_light.png");

        render_dashboard_preview_png(&snap, true, &gray_dark).expect("Grayscale dark dashboard");
        render_dashboard_preview_png(&snap, false, &gray_light).expect("Grayscale light dashboard");
        render_hud_preview_png(&snap, true, &hud_gray_dark).expect("Grayscale dark HUD");
        render_hud_preview_png(&snap, false, &hud_gray_light).expect("Grayscale light HUD");

        let png_magic = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        for p in [&gray_dark, &gray_light, &hud_gray_dark, &hud_gray_light] {
            let bytes = std::fs::read(p).expect("read grayscale PNG");
            assert!(bytes.starts_with(&png_magic));
            assert!(bytes.len() > 5_000, "grayscale PNG unexpectedly small: {}", bytes.len());
        }
    }

    #[test]
    fn test_forecast_card_visibility_and_dynamic_height() {
        assert_eq!(CardKind::COUNT, 9);
        assert_eq!(CardKind::ALL.len(), CardKind::COUNT);
        assert_eq!(CardKind::Forecast.as_tag(), 6);
        assert_eq!(CardKind::SiliconDie.as_tag(), 7);
        assert_eq!(CardKind::BatteryVampire.as_tag(), 8);
        assert_eq!(CardKind::from_tag(6), Some(CardKind::Forecast));
        assert_eq!(CardKind::from_tag(7), Some(CardKind::SiliconDie));
        assert_eq!(CardKind::from_tag(8), Some(CardKind::BatteryVampire));
        assert_eq!(CardKind::from_tag(9), None);

        // Default visibility keeps Forecast card disabled so default previews stay unchanged
        let default_snap = DashboardSnapshot::sample_apple_m4();
        assert!(!default_snap.visibility.show_forecast);
        assert!(!CardKind::Forecast.is_visible(default_snap.visibility));
        assert_eq!(card_height(CardKind::Forecast, &default_snap), 0.0);
        assert!(!visible_cards(&default_snap).contains(&CardKind::Forecast));

        // Sample with forecast enabled has non-zero height and both charts
        let mut snap = DashboardSnapshot::sample_apple_m4_with_forecast();
        assert!(snap.visibility.show_forecast);
        assert!(CardKind::Forecast.is_visible(snap.visibility));
        assert!(visible_cards(&snap).contains(&CardKind::Forecast));
        assert!(has_forecast_temp_chart(&snap));

        let full_h = card_height(CardKind::Forecast, &snap);
        assert!(full_h > 200.0, "expected full forecast card height > 200, got {full_h}");

        // Auto-scaled temp range includes past actual, past predicted, and future confidence band
        let tr = compute_forecast_temp_range(&snap.forecast.temp_timeline);
        assert!(tr.min <= 45.0 && tr.max >= 55.0 && tr.max - tr.min >= 20.0);
        assert!((TempScale::Fahrenheit.convert_delta(1.0) - 1.8).abs() < 1e-4);

        // Removing temp forecast data hides the second chart and shrinks height cleanly
        snap.forecast.cpu_temp_c = None;
        snap.forecast.temp_timeline = ForecastTimelineSeries::default();
        assert!(!has_forecast_temp_chart(&snap));
        let single_chart_h = card_height(CardKind::Forecast, &snap);
        assert!(single_chart_h < full_h && single_chart_h > 100.0);

        // Hiding charts shrinks further to header + tiles + footer
        snap.visibility.show_charts = false;
        let no_charts_h = card_height(CardKind::Forecast, &snap);
        assert!(no_charts_h < single_chart_h && no_charts_h > 60.0);

        // Disabling forecast collapses height cleanly to 0
        snap.visibility.show_forecast = false;
        assert_eq!(card_height(CardKind::Forecast, &snap), 0.0);
    }

    #[test]
    fn test_forecast_card_view_and_previews_png() {
        let mut snap = DashboardSnapshot::sample_apple_m4_with_forecast();
        let shared = std::sync::Arc::new(std::sync::Mutex::new(snap.clone()));

        with_autorelease_pool(|| unsafe {
            let view = create_card_view(CardKind::Forecast, std::sync::Arc::clone(&shared));
            assert!(!view.is_null());
            let initial: NSRect = msg_send![view, frame];
            assert!((initial.size.height - card_height(CardKind::Forecast, &snap)).abs() < 0.5);

            snap.visibility.show_charts = false;
            *shared.lock().unwrap() = snap.clone();
            update_card_frame(view, &snap);
            invalidate_card_view(view);
            let updated: NSRect = msg_send![view, frame];
            assert!(updated.size.height < initial.size.height);
            assert!((updated.size.height - card_height(CardKind::Forecast, &snap)).abs() < 0.5);
        });

        let out_dir = std::env::var("MACMON_PREVIEW_OUT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("macmon_v2_graphics_previews"));

        let snap_full = DashboardSnapshot::sample_apple_m4_with_forecast();
        let dark_path = out_dir.join("forecast_dashboard_dark.png");
        let light_path = out_dir.join("forecast_dashboard_light.png");
        render_dashboard_preview_png(&snap_full, true, &dark_path)
            .expect("Forecast Dark Mode preview");
        render_dashboard_preview_png(&snap_full, false, &light_path)
            .expect("Forecast Light Mode preview");

        let mut snap_gray = snap_full.clone();
        snap_gray.theme_style = ThemeStyle::Grayscale;
        let gray_dark_path = out_dir.join("forecast_dashboard_grayscale_dark.png");
        let gray_light_path = out_dir.join("forecast_dashboard_grayscale_light.png");
        render_dashboard_preview_png(&snap_gray, true, &gray_dark_path)
            .expect("Forecast Grayscale Dark preview");
        render_dashboard_preview_png(&snap_gray, false, &gray_light_path)
            .expect("Forecast Grayscale Light preview");

        // Also smoke-test Fahrenheit full forecast + Warmup empty state rendering
        let mut snap_f = snap_full.clone();
        snap_f.temp_scale = TempScale::Fahrenheit;
        snap_f.high_contrast_borders = false;
        let f_light_path = out_dir.join("forecast_dashboard_fahrenheit_light.png");
        render_dashboard_preview_png(&snap_f, false, &f_light_path)
            .expect("Forecast Fahrenheit Light preview");

        let mut snap_warmup = DashboardSnapshot::sample_apple_m4();
        snap_warmup.visibility.show_forecast = true;
        snap_warmup.temp_scale = TempScale::Fahrenheit;
        snap_warmup.high_contrast_borders = false;
        snap_warmup.forecast.enabled = true;
        snap_warmup.forecast.elapsed_secs = 20;
        snap_warmup.forecast.algorithm_name = "Holt Damped + Thermal".to_string();
        let warmup_path = out_dir.join("forecast_dashboard_warmup_f.png");
        render_dashboard_preview_png(&snap_warmup, false, &warmup_path)
            .expect("Forecast Warmup Fahrenheit Light preview");

        let png_magic = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        for p in [
            &dark_path,
            &light_path,
            &gray_dark_path,
            &gray_light_path,
            &f_light_path,
            &warmup_path,
        ] {
            let bytes = std::fs::read(p).expect("read forecast PNG");
            assert!(bytes.starts_with(&png_magic));
            assert!(bytes.len() > 10_000, "forecast PNG unexpectedly small: {}", bytes.len());
        }
    }

    #[test]
    fn test_silicon_die_card_visibility_height_and_previews() {
        let mut snap = DashboardSnapshot::sample_apple_m4();
        assert!(!snap.visibility.show_silicon_die);
        assert_eq!(card_height(CardKind::SiliconDie, &snap), 0.0);

        snap = DashboardSnapshot::sample_apple_m4_experimental();
        assert!(snap.visibility.show_silicon_die);
        assert!(CardKind::SiliconDie.is_visible(snap.visibility));
        let h = card_height(CardKind::SiliconDie, &snap);
        assert!(h > 150.0, "expected silicon die height > 150, got {h}");

        let out_dir = std::env::var("MACMON_PREVIEW_OUT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("macmon_v2_graphics_previews"));
        let dark = out_dir.join("experimental_die_dark.png");
        let light = out_dir.join("experimental_die_light.png");
        let mut snap_gray = snap.clone();
        snap_gray.theme_style = ThemeStyle::Grayscale;
        let gray = out_dir.join("experimental_die_gray.png");

        render_dashboard_preview_png(&snap, true, &dark).expect("Die Dark preview");
        render_dashboard_preview_png(&snap, false, &light).expect("Die Light preview");
        render_dashboard_preview_png(&snap_gray, true, &gray).expect("Die Grayscale preview");

        let png_magic = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        for p in [&dark, &light, &gray] {
            let bytes = std::fs::read(p).expect("read die preview PNG");
            assert!(bytes.starts_with(&png_magic));
            assert!(bytes.len() > 10_000);
        }
    }

    #[test]
    fn test_battery_vampire_card_visibility_height_and_previews() {
        let mut snap = DashboardSnapshot::sample_apple_m4();
        assert!(!snap.visibility.show_battery_vampire);
        assert_eq!(card_height(CardKind::BatteryVampire, &snap), 0.0);

        snap = DashboardSnapshot::sample_apple_m4_experimental();
        assert!(snap.visibility.show_battery_vampire);
        assert!(CardKind::BatteryVampire.is_visible(snap.visibility));
        let full_h = card_height(CardKind::BatteryVampire, &snap);
        assert!(full_h > 140.0, "expected full vampire card height > 140, got {full_h}");

        let mut single = snap.clone();
        single.vampire.top_vampires.truncate(1);
        let one_row_h = card_height(CardKind::BatteryVampire, &single);
        assert!(one_row_h < full_h && one_row_h > 80.0);

        let shared = std::sync::Arc::new(std::sync::Mutex::new(snap.clone()));
        with_autorelease_pool(|| unsafe {
            let view = create_card_view(CardKind::BatteryVampire, std::sync::Arc::clone(&shared));
            assert!(!view.is_null());
            let initial: NSRect = msg_send![view, frame];
            assert!((initial.size.height - full_h).abs() < 0.5);

            *shared.lock().unwrap() = single.clone();
            update_card_frame(view, &single);
            invalidate_card_view(view);
            let updated: NSRect = msg_send![view, frame];
            assert!((updated.size.height - one_row_h).abs() < 0.5);
        });

        let out_dir = std::env::var("MACMON_PREVIEW_OUT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("macmon_v2_graphics_previews"));
        let dark = out_dir.join("experimental_vamp_dark.png");
        let light = out_dir.join("experimental_vamp_light.png");
        let mut snap_gray = snap.clone();
        snap_gray.theme_style = ThemeStyle::Grayscale;
        let gray_dark = out_dir.join("experimental_vamp_gray_dark.png");
        let gray_light = out_dir.join("experimental_vamp_gray_light.png");

        render_dashboard_preview_png(&snap, true, &dark).expect("Vampire Dark preview");
        render_dashboard_preview_png(&snap, false, &light).expect("Vampire Light preview");
        render_dashboard_preview_png(&snap_gray, true, &gray_dark)
            .expect("Vampire Grayscale Dark preview");
        render_dashboard_preview_png(&snap_gray, false, &gray_light)
            .expect("Vampire Grayscale Light preview");

        let png_magic = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        for p in [&dark, &light, &gray_dark, &gray_light] {
            let bytes = std::fs::read(p).expect("read vampire preview PNG");
            assert!(bytes.starts_with(&png_magic));
            assert!(bytes.len() > 10_000);
        }
    }
}
