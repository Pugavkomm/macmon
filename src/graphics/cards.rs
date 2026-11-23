//! Custom native Retina `NSView` subclass (`MacMonCardView`) and rendering
//! implementations for all 5 MacMon v2.0.0 graphical dashboard cards.

#![allow(unexpected_cfgs)]

use super::layout::{
    card_height, compute_core_bar_layout, compute_forecast_temp_range, compute_memory_segments,
    compute_power_range, compute_rate_range, compute_temp_range, has_forecast_temp_chart,
    normalize_series, pressure_level, thermal_fill_ratio, thermal_level, ChartRange, Point,
    PressureLevel, Rect, ThermalLevel, ACTIVITY_BAT_HEALTH_H, ACTIVITY_HW_ROW_H, ACTIVITY_IO_GAP,
    ACTIVITY_IO_ROW_H, ACTIVITY_POWER_SPARK_H, ACTIVITY_RAILS_H, CARD_OUTER_X, CARD_OUTER_Y,
    CARD_PAD_X, CARD_PAD_Y, CARD_WIDTH, CONTENT_X, CPU_CHART_BOX_H, CPU_FALLBACK_BAR_H,
    CPU_PER_CORE_HEADER_H, DIE_DIAG_H, DIE_PACKAGE_H, FORECAST_CHART_BOX_H, FORECAST_FOOTER_H,
    FORECAST_TILES_H, FORECAST_XAXIS_H, LEGEND_ROW_H, MAX_DISPLAYED_PROCESSES,
    MAX_DISPLAYED_SENSORS, MAX_DISPLAYED_VAMPIRES, MEM_BAR_H, MEM_CHART_BOX_H, MEM_LEGEND_H,
    MEM_SWAP_ROW_H, PROCESS_ROW_GAP, PROCESS_ROW_H, PROCESS_SUBHEADER_H, SECTION_HEADER_H,
    SENSOR_FALLBACK_H, SENSOR_ROW_GAP, SENSOR_ROW_H, THERMAL_CHART_BOX_H, VAMPIRE_ROW_GAP,
    VAMPIRE_ROW_H, VAMPIRE_SLEEP_H, VAMPIRE_SUBHEADER_H,
};
use super::model::{
    format_mem_short, format_minutes_short, format_rate_compact, format_sleep_duration_compact,
    format_swap_mb, format_uptime, format_wakeups_compact, format_watts_compact, CardKind,
    DashboardSnapshot, ForecastTimelineSeries, ThemeStyle,
};
use super::objc_helpers::{
    clip_rounded_rect, draw_area_series, draw_area_series_styled, draw_circle_dot, draw_line,
    draw_line_series, draw_line_series_styled, draw_line_swatch, draw_pill_badge_right, draw_text,
    fill_and_stroke_rounded_rect, fill_rounded_rect, measure_text_width, ns_font,
    restore_graphics_state, save_graphics_state, set_view_needs_display, with_autorelease_pool, Id,
    LineStyle, NSPoint, NSRect, NSSize, TextAlign, ThemeColors, FONT_WEIGHT_BOLD,
    FONT_WEIGHT_MEDIUM, FONT_WEIGHT_REGULAR, FONT_WEIGHT_SEMIBOLD,
};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, YES};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, Once};

const CARD_VIEW_CLASS_NAME: &str = "MacMonCardView";
const IVAR_CARD_KIND: &str = "_macmonCardKind";
const IVAR_STATE_PTR: &str = "_macmonStatePtr";
const NS_VIEW_WIDTH_SIZABLE: usize = 1 << 1;

static REGISTER_CARD_VIEW: Once = Once::new();

type SharedSnapshot = Arc<Mutex<DashboardSnapshot>>;

/// Registers the custom `MacMonCardView` subclass of `NSView` exactly once.
fn ensure_card_view_class() -> &'static Class {
    REGISTER_CARD_VIEW.call_once(|| {
        let superclass = Class::get("NSView").expect("NSView class");
        let mut decl = ClassDecl::new(CARD_VIEW_CLASS_NAME, superclass)
            .expect("register MacMonCardView class");

        decl.add_ivar::<isize>(IVAR_CARD_KIND);
        decl.add_ivar::<*mut c_void>(IVAR_STATE_PTR);

        unsafe {
            decl.add_method(
                sel!(isFlipped),
                card_view_is_flipped as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(setFrameSize:),
                card_view_set_frame_size as extern "C" fn(&mut Object, Sel, NSSize),
            );
            decl.add_method(
                sel!(drawRect:),
                card_view_draw_rect as extern "C" fn(&Object, Sel, NSRect),
            );
            decl.add_method(
                sel!(dealloc),
                card_view_dealloc as extern "C" fn(&mut Object, Sel),
            );
        }

        decl.register();
    });

    Class::get(CARD_VIEW_CLASS_NAME).expect("MacMonCardView class")
}

extern "C" fn card_view_is_flipped(_this: &Object, _cmd: Sel) -> BOOL {
    YES
}

extern "C" fn card_view_set_frame_size(this: &mut Object, _cmd: Sel, new_size: NSSize) {
    unsafe {
        let old_bounds: NSRect = msg_send![this, bounds];
        let superclass = Class::get("NSView").expect("NSView");
        let _: () = msg_send![super(this, superclass), setFrameSize: new_size];
        if (old_bounds.size.width - new_size.width).abs() > 0.5
            || (old_bounds.size.height - new_size.height).abs() > 0.5
        {
            let _: () = msg_send![this, setNeedsDisplay: YES as BOOL];
        }
    }
}

extern "C" fn card_view_dealloc(this: &mut Object, _cmd: Sel) {
    unsafe {
        let ptr: *mut c_void = *this.get_ivar(IVAR_STATE_PTR);
        if !ptr.is_null() {
            let _ = Box::from_raw(ptr as *mut SharedSnapshot);
            this.set_ivar(IVAR_STATE_PTR, std::ptr::null_mut::<c_void>());
        }
        let superclass = Class::get("NSView").expect("NSView");
        let _: () = msg_send![super(this, superclass), dealloc];
    }
}

extern "C" fn card_view_draw_rect(this: &Object, _cmd: Sel, _dirty_rect: NSRect) {
    // Strict per-repaint autorelease pool so zero ObjC objects leak.
    with_autorelease_pool(|| unsafe {
        let kind_tag: isize = *this.get_ivar(IVAR_CARD_KIND);
        let state_ptr: *mut c_void = *this.get_ivar(IVAR_STATE_PTR);
        let Some(kind) = CardKind::from_tag(kind_tag) else {
            return;
        };
        if state_ptr.is_null() {
            return;
        }
        let shared = &*(state_ptr as *const SharedSnapshot);
        let snapshot = match shared.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };

        let bounds: NSRect = msg_send![this, bounds];
        let view_w = bounds.size.width.max(CARD_WIDTH);
        let view_h = bounds.size.height;
        if view_h <= 1.0 {
            return;
        }

        let colors = ThemeColors::for_options(
            snapshot.high_contrast_borders,
            snapshot.theme_style == ThemeStyle::Grayscale,
        );
        draw_card(kind, &snapshot, view_w, view_h, &colors);
    });
}

// ============================================================================
// Public Custom NSView Lifecycle API
// ============================================================================

/// Creates a custom Retina `NSView` for `kind` backed by `shared_state`.
///
/// Returns an **autoreleased** `NSView*` sized to `(CARD_WIDTH, card_height)`.
/// Attach it via `NSMenuItem.setView:` or `NSView.addSubview:` inside the active
/// autorelease pool so AppKit retains it cleanly.
pub fn create_card_view(kind: CardKind, shared_state: Arc<Mutex<DashboardSnapshot>>) -> Id {
    let initial_h = match shared_state.lock() {
        Ok(guard) => card_height(kind, &guard),
        Err(poisoned) => card_height(kind, &poisoned.into_inner()),
    };

    let cls = ensure_card_view_class();
    unsafe {
        let view: Id = msg_send![cls, alloc];
        let frame = NSRect::new(0.0, 0.0, CARD_WIDTH, initial_h.max(1.0));
        let view: Id = msg_send![view, initWithFrame: frame];
        let _: () = msg_send![view, setAutoresizingMask: NS_VIEW_WIDTH_SIZABLE];
        let obj = &mut *view;
        obj.set_ivar(IVAR_CARD_KIND, kind.as_tag());
        let boxed = Box::into_raw(Box::new(shared_state)) as *mut c_void;
        obj.set_ivar(IVAR_STATE_PTR, boxed);
        msg_send![view, autorelease]
    }
}

/// Updates `view`'s frame height to match `card_height(kind, snapshot)` if changed,
/// while preserving any wider menu width assigned by AppKit's `NSMenuItemViewer`.
///
/// Reads the view's `CardKind` from its instance variable set during `create_card_view`.
pub fn update_card_frame(view: Id, snapshot: &DashboardSnapshot) {
    if view.is_null() {
        return;
    }
    unsafe {
        let obj = &*view;
        let kind_tag: isize = *obj.get_ivar(IVAR_CARD_KIND);
        let Some(kind) = CardKind::from_tag(kind_tag) else {
            return;
        };
        let target_h = card_height(kind, snapshot).max(1.0);
        let current: NSRect = msg_send![view, frame];
        let target_w = current.size.width.max(CARD_WIDTH);
        if (current.size.height - target_h).abs() > 0.5
            || (current.size.width - target_w).abs() > 0.5
        {
            let _: () = msg_send![
                view,
                setFrameSize: NSSize {
                    width: target_w,
                    height: target_h,
                }
            ];
        }
    }
}

/// Marks a card view dirty (`setNeedsDisplay:YES`) so AppKit repaints it on the next frame.
pub fn invalidate_card_view(view: Id) {
    unsafe {
        set_view_needs_display(view);
    }
}

// ============================================================================
// Card Dispatch & Shared Chrome
// ============================================================================

#[derive(Clone, Copy)]
struct CardWidthLayout {
    box_w: f64,
    content_w: f64,
    content_right: f64,
}

impl CardWidthLayout {
    fn from_view_width(view_w: f64) -> Self {
        let w = view_w.max(CARD_WIDTH);
        let box_w = (w - CARD_OUTER_X * 2.0).max(100.0);
        let content_w = (box_w - CARD_PAD_X * 2.0).max(80.0);
        Self {
            box_w,
            content_w,
            content_right: CONTENT_X + content_w,
        }
    }
}

pub(crate) unsafe fn draw_card(
    kind: CardKind,
    s: &DashboardSnapshot,
    view_w: f64,
    view_h: f64,
    c: &ThemeColors,
) {
    let wl = CardWidthLayout::from_view_width(view_w);
    unsafe {
        match kind {
            CardKind::Header => draw_header_card(s, wl, view_h, c),
            CardKind::Cpu => draw_cpu_card(s, wl, view_h, c),
            CardKind::Thermal => draw_thermal_card(s, wl, view_h, c),
            CardKind::Memory => draw_memory_card(s, wl, view_h, c),
            CardKind::Activity => draw_activity_card(s, wl, view_h, c),
            CardKind::Processes => draw_processes_card(s, wl, view_h, c),
            CardKind::Forecast => draw_forecast_card(s, wl, view_h, c),
            CardKind::SiliconDie => draw_silicon_die_card(s, wl, view_h, c),
            CardKind::BatteryVampire => draw_battery_vampire_card(s, wl, view_h, c),
        }
    }
}

unsafe fn draw_card_surface(wl: CardWidthLayout, view_h: f64, c: &ThemeColors) {
    let box_rect = Rect::new(
        CARD_OUTER_X,
        CARD_OUTER_Y,
        wl.box_w,
        (view_h - CARD_OUTER_Y * 2.0).max(0.0),
    );
    unsafe {
        fill_and_stroke_rounded_rect(box_rect, 8.0, c.card_fill, c.card_border, c.card_border_w);
    }
}

unsafe fn draw_legend_item_right(
    right_x: f64,
    y: f64,
    label: &str,
    dot_color: Id,
    text_color: Id,
    font: Id,
) -> f64 {
    unsafe {
        let w = measure_text_width(label, font).ceil();
        let text_x = right_x - w;
        draw_text(
            label,
            Rect::new(text_x, y, w + 1.0, LEGEND_ROW_H),
            font,
            text_color,
            TextAlign::Left,
        );
        draw_circle_dot(text_x - 5.5, y + 5.5, 2.3, dot_color);
        w + 11.0
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_legend_line_item_right(
    right_x: f64,
    y: f64,
    label: &str,
    color: Id,
    style: LineStyle,
    text_color: Id,
    font: Id,
    grayscale: bool,
) -> f64 {
    unsafe {
        if !grayscale {
            return draw_legend_item_right(right_x, y, label, color, text_color, font);
        }
        let w = measure_text_width(label, font).ceil();
        let text_x = right_x - w;
        draw_text(
            label,
            Rect::new(text_x, y, w + 1.0, LEGEND_ROW_H),
            font,
            text_color,
            TextAlign::Left,
        );
        draw_line_swatch(text_x - 16.5, y + 5.5, 13.0, 1.5, color, style);
        w + 19.5
    }
}

unsafe fn draw_grid_chart_frame(
    box_rect: Rect,
    top_label: &str,
    mid_label: &str,
    bot_label: &str,
    c: &ThemeColors,
) -> Rect {
    unsafe {
        fill_and_stroke_rounded_rect(
            box_rect,
            5.5,
            c.chart_bg,
            c.sub_border,
            c.sub_border_w,
        );

        let axis_font = ns_font(7.5, FONT_WEIGHT_REGULAR, true);
        let axis_w = 27.0;
        let plot_x = box_rect.x + axis_w + 4.0;
        let plot_w = (box_rect.w - axis_w - 9.0).max(10.0);
        let plot_y = box_rect.y + 6.0;
        let plot_h = (box_rect.h - 12.0).max(8.0);
        let plot_rect = Rect::new(plot_x, plot_y, plot_w, plot_h);

        let ys = [plot_y, plot_y + plot_h * 0.5, plot_y + plot_h];
        let labels = [top_label, mid_label, bot_label];

        for (i, (&gy, lbl)) in ys.iter().zip(labels.iter()).enumerate() {
            let dashed = i == 1;
            draw_line(
                Point { x: plot_x, y: gy },
                Point {
                    x: plot_rect.right(),
                    y: gy,
                },
                c.divider_w,
                c.grid_line,
                dashed,
            );
            draw_text(
                lbl,
                Rect::new(box_rect.x + 2.0, gy - 5.0, axis_w, 10.0),
                axis_font,
                c.tertiary_label,
                TextAlign::Right,
            );
        }

        plot_rect
    }
}

fn thermal_color(temp_c: f32, c: &ThemeColors) -> Id {
    match thermal_level(temp_c) {
        ThermalLevel::Cool => c.teal,
        ThermalLevel::Warm => c.amber,
        ThermalLevel::Hot => c.orange,
        ThermalLevel::Critical => c.red,
    }
}

// ============================================================================
// Card 1 — Header
// ============================================================================

unsafe fn draw_header_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let content_right = wl.content_right;
        let pill_font = ns_font(9.5, FONT_WEIGHT_SEMIBOLD, true);
        let pill_h = 18.0;
        let pill_y = (view_h - pill_h) * 0.5;

        // Rightmost pill: Live SoC Power
        let power_text = format!("{:.1} W", s.activity.soc_power_w);
        let power_w = draw_pill_badge_right(
            &power_text,
            content_right,
            pill_y,
            pill_h,
            pill_font,
            ThemeColors::with_alpha(c.orange, 0.14),
            c.accent_border(c.orange),
            c.pill_border_w,
            c.label,
            Some(c.orange),
        );

        // Second pill: Version badge (`v2.0.0`)
        let ver_text = format!("v{}", s.app_version);
        let ver_w = draw_pill_badge_right(
            &ver_text,
            content_right - power_w - 5.0,
            pill_y,
            pill_h,
            pill_font,
            ThemeColors::with_alpha(c.blue, 0.14),
            c.accent_border(c.blue),
            c.pill_border_w,
            c.blue,
            None,
        );

        let left_w = (wl.content_w - power_w - ver_w - 13.0).max(80.0);

        // Title: ` Apple M4`
        let title_font = ns_font(12.5, FONT_WEIGHT_BOLD, false);
        let title = format!("\u{F8FF} {}", s.chip_name);
        draw_text(
            &title,
            Rect::new(CONTENT_X, 9.0, left_w, 16.0),
            title_font,
            c.label,
            TextAlign::Left,
        );

        // Subtitle: `Mac16,12 • Up 2d 4h`
        let subtitle = match (&s.mac_model, s.uptime_secs) {
            (Some(model), Some(up)) => format!("{} • Up {}", model, format_uptime(up)),
            (Some(model), None) => model.clone(),
            (None, Some(up)) => format!("Up {}", format_uptime(up)),
            (None, None) => "Apple Silicon".to_string(),
        };
        let sub_font = ns_font(10.0, FONT_WEIGHT_REGULAR, true);
        draw_text(
            &subtitle,
            Rect::new(CONTENT_X, 26.5, left_w, 13.0),
            sub_font,
            c.secondary_label,
            TextAlign::Left,
        );
    }
}

// ============================================================================
// Card 2 — Processor & GPU
// ============================================================================

unsafe fn draw_cpu_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let summary_font = ns_font(10.0, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "PROCESSOR & GPU",
            Rect::new(CONTENT_X, y, 114.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let summary = if s.gpu_freq_mhz > 0 {
            format!(
                "CPU {:.0}% • GPU {:.0}% @ {:.1} GHz",
                s.cpu_load_pct.clamp(0.0, 100.0),
                s.gpu_load_pct.clamp(0.0, 100.0),
                s.gpu_freq_mhz as f64 / 1000.0
            )
        } else {
            format!(
                "CPU {:.0}% • GPU {:.0}%",
                s.cpu_load_pct.clamp(0.0, 100.0),
                s.gpu_load_pct.clamp(0.0, 100.0),
            )
        };
        draw_text(
            &summary,
            Rect::new(
                CONTENT_X + 114.0,
                y - 0.5,
                wl.content_w - 114.0,
                SECTION_HEADER_H,
            ),
            summary_font,
            c.label,
            TextAlign::Right,
        );
        y += SECTION_HEADER_H;

        // 1. Real-time Load Area/Sparkline Chart
        if s.visibility.show_charts {
            y += 5.0;
            let leg_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);
            draw_text(
                "Load History",
                Rect::new(CONTENT_X, y, 90.0, LEGEND_ROW_H),
                leg_font,
                c.tertiary_label,
                TextAlign::Left,
            );

            let gpu_col = if c.grayscale {
                c.teal
            } else {
                ThemeColors::with_alpha(c.purple, 0.85)
            };
            let gpu_style = if c.grayscale {
                LineStyle::Dotted
            } else {
                LineStyle::Solid
            };
            let e_col = if c.grayscale { c.amber } else { c.teal };
            let e_style = if c.grayscale {
                LineStyle::Dashed
            } else {
                LineStyle::Solid
            };
            let p_col = c.blue;
            let p_style = LineStyle::Solid;

            let mut rx = wl.content_right;
            if !s.history.gpu_load.is_empty() {
                let w = draw_legend_line_item_right(
                    rx,
                    y,
                    "GPU",
                    gpu_col,
                    gpu_style,
                    c.secondary_label,
                    leg_font,
                    c.grayscale,
                );
                rx -= w + 6.0;
            }
            if !s.history.e_core_load.is_empty() {
                let w = draw_legend_line_item_right(
                    rx,
                    y,
                    "E-Core",
                    e_col,
                    e_style,
                    c.secondary_label,
                    leg_font,
                    c.grayscale,
                );
                rx -= w + 6.0;
            }
            let p_lbl = if !s.history.p_core_load.is_empty() {
                "P-Core"
            } else {
                "CPU"
            };
            let _ = draw_legend_line_item_right(
                rx,
                y,
                p_lbl,
                p_col,
                p_style,
                c.secondary_label,
                leg_font,
                c.grayscale,
            );

            y += LEGEND_ROW_H + 2.0;

            let chart_box = Rect::new(CONTENT_X, y, wl.content_w, CPU_CHART_BOX_H);
            let plot = draw_grid_chart_frame(chart_box, "100%", "50%", "0%", c);

            // E-Core series (back)
            if !s.history.e_core_load.is_empty() {
                let pts = normalize_series(&s.history.e_core_load, plot, ChartRange::PERCENT);
                draw_area_series_styled(
                    &pts,
                    plot.bottom(),
                    e_col,
                    if c.grayscale { 1.4 } else { 1.35 },
                    if c.grayscale { 0.0 } else { 0.16 },
                    0.01,
                    e_style,
                );
            }

            // GPU series (subtle overlay or dotted trace in grayscale)
            if !s.history.gpu_load.is_empty() {
                let pts = normalize_series(&s.history.gpu_load, plot, ChartRange::PERCENT);
                draw_line_series_styled(&pts, gpu_col, if c.grayscale { 1.5 } else { 1.15 }, gpu_style);
            }

            // P-Core or Total CPU series (front)
            let primary = if !s.history.p_core_load.is_empty() {
                &s.history.p_core_load
            } else {
                &s.history.cpu_load
            };
            if !primary.is_empty() {
                let pts = normalize_series(primary, plot, ChartRange::PERCENT);
                draw_area_series_styled(
                    &pts,
                    plot.bottom(),
                    p_col,
                    1.6,
                    if c.grayscale { 0.16 } else { 0.28 },
                    0.02,
                    p_style,
                );
            }

            y += CPU_CHART_BOX_H;
        }

        // 2. Per-Core Vertical Bar Cluster
        if s.visibility.show_per_core {
            y += 7.0;
            if !s.cores.is_empty() {
                let e_count = s.cores.iter().filter(|core| core.is_efficiency()).count();
                let p_count = s.cores.len().saturating_sub(e_count);
                let sub_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);

                draw_text(
                    "Per-Core Load & Clock",
                    Rect::new(CONTENT_X, y, 130.0, CPU_PER_CORE_HEADER_H),
                    sub_font,
                    c.tertiary_label,
                    TextAlign::Left,
                );

                let mut rx = wl.content_right;
                if p_count > 0 {
                    let lbl = format!("P-Core ({})", p_count);
                    let w =
                        draw_legend_item_right(rx, y, &lbl, c.blue, c.secondary_label, sub_font);
                    rx -= w + 7.0;
                }
                if e_count > 0 {
                    let lbl = format!("E-Core ({})", e_count);
                    let _ =
                        draw_legend_item_right(rx, y, &lbl, c.teal, c.secondary_label, sub_font);
                }

                y += CPU_PER_CORE_HEADER_H + 4.0;

                let (bars, _) = compute_core_bar_layout(&s.cores, CONTENT_X, y, wl.content_w);
                let pct_font = ns_font(7.5, FONT_WEIGHT_MEDIUM, true);
                let name_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, false);
                let freq_font = ns_font(7.0, FONT_WEIGHT_REGULAR, true);

                for bar in bars {
                    let core = &s.cores[bar.index];
                    let load = core.load_pct.clamp(0.0, 100.0);

                    // Top % text
                    let pct_str = format!("{:.0}%", load.round());
                    draw_text(
                        &pct_str,
                        bar.pct_label_rect,
                        pct_font,
                        c.secondary_label,
                        TextAlign::Center,
                    );

                    // Vertical bar track
                    fill_rounded_rect(bar.bar_track_rect, 3.0, c.track_fill);

                    // Bottom-up filled bar
                    let fill_h = ((load as f64 / 100.0) * bar.bar_track_rect.h)
                        .max(if load > 0.5 { 2.5 } else { 0.0 });
                    if fill_h > 0.0 {
                        let fill_color = if c.grayscale {
                            if bar.is_efficiency {
                                c.teal
                            } else {
                                c.blue
                            }
                        } else if bar.is_efficiency {
                            if load >= 85.0 {
                                c.green
                            } else {
                                c.teal
                            }
                        } else if load >= 85.0 {
                            c.orange
                        } else if load >= 65.0 {
                            c.indigo
                        } else {
                            c.blue
                        };

                        save_graphics_state();
                        clip_rounded_rect(bar.bar_track_rect, 3.0);
                        let fill_rect = Rect::new(
                            bar.bar_track_rect.x,
                            bar.bar_track_rect.bottom() - fill_h,
                            bar.bar_track_rect.w,
                            fill_h,
                        );
                        fill_rounded_rect(fill_rect, 2.0, fill_color);
                        restore_graphics_state();
                    }
                    if c.high_contrast {
                        super::objc_helpers::stroke_rounded_rect(
                            bar.bar_track_rect,
                            3.0,
                            0.55,
                            c.sub_border,
                        );
                    }

                    // Core label (`E0`, `P0`)
                    draw_text(
                        &core.label,
                        bar.name_label_rect,
                        name_font,
                        c.label,
                        TextAlign::Center,
                    );

                    // Compact GHz frequency (`2.6G`, `4.1G`)
                    let freq = core.freq_ghz_short();
                    draw_text(
                        &freq,
                        bar.freq_label_rect,
                        freq_font,
                        c.tertiary_label,
                        TextAlign::Center,
                    );
                }
            } else {
                // Graceful fallback when per-core samples are unavailable
                let lbl_font = ns_font(9.5, FONT_WEIGHT_MEDIUM, true);
                draw_text(
                    "Total CPU",
                    Rect::new(CONTENT_X, y + 1.0, 62.0, CPU_FALLBACK_BAR_H),
                    lbl_font,
                    c.secondary_label,
                    TextAlign::Left,
                );
                let track = Rect::new(CONTENT_X + 66.0, y + 5.0, wl.content_w - 108.0, 7.0);
                fill_rounded_rect(track, 3.5, c.track_fill);
                let fill_w = (s.cpu_load_pct.clamp(0.0, 100.0) as f64 / 100.0) * track.w;
                if fill_w > 0.5 {
                    fill_rounded_rect(
                        Rect::new(track.x, track.y, fill_w.max(4.0), track.h),
                        3.5,
                        c.blue,
                    );
                }
                if c.high_contrast {
                    super::objc_helpers::stroke_rounded_rect(track, 3.5, 0.55, c.sub_border);
                }
                let pct = format!("{:.1}%", s.cpu_load_pct.clamp(0.0, 100.0));
                draw_text(
                    &pct,
                    Rect::new(wl.content_right - 38.0, y + 1.0, 38.0, CPU_FALLBACK_BAR_H),
                    lbl_font,
                    c.label,
                    TextAlign::Right,
                );
            }
        }
    }
}

// ============================================================================
// Card 3 — Thermals
// ============================================================================

unsafe fn draw_thermal_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let summary_font = ns_font(9.5, FONT_WEIGHT_SEMIBOLD, true);
        let scale = s.temp_scale;

        draw_text(
            "THERMALS",
            Rect::new(CONTENT_X, y, 70.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let cpu_part = match (s.cpu_temp_c, s.cpu_temp_peak_c) {
            (Some(avg), Some(pk)) if (pk - avg).abs() >= 0.5 => {
                format!("CPU {} (Pk {})", scale.format_temp(avg), scale.format_temp_short(pk))
            }
            (Some(avg), _) => format!("CPU {}", scale.format_temp(avg)),
            (None, _) => "CPU --".to_string(),
        };
        let gpu_part = match s.gpu_temp_c {
            Some(g) => format!("GPU {}", scale.format_temp(g)),
            None => "GPU N/A".to_string(),
        };
        let summary = format!("{} • {}", cpu_part, gpu_part);

        draw_text(
            &summary,
            Rect::new(
                CONTENT_X + 70.0,
                y - 0.5,
                wl.content_w - 70.0,
                SECTION_HEADER_H,
            ),
            summary_font,
            c.label,
            TextAlign::Right,
        );
        y += SECTION_HEADER_H;

        // 1. Temperature History Chart
        if s.visibility.show_charts {
            y += 5.0;
            let leg_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);
            draw_text(
                "Temperature History",
                Rect::new(CONTENT_X, y, 120.0, LEGEND_ROW_H),
                leg_font,
                c.tertiary_label,
                TextAlign::Left,
            );

            let cpu_stroke = s
                .cpu_temp_c
                .map(|t| {
                    if t >= 85.0 {
                        c.red
                    } else {
                        c.orange
                    }
                })
                .unwrap_or(c.orange);

            let gpu_col = if c.grayscale { c.teal } else { c.purple };
            let gpu_style = if c.grayscale {
                LineStyle::Dashed
            } else {
                LineStyle::Solid
            };

            let mut rx = wl.content_right;
            if !s.history.gpu_temp_c.is_empty() {
                let w = draw_legend_line_item_right(
                    rx,
                    y,
                    "GPU",
                    gpu_col,
                    gpu_style,
                    c.secondary_label,
                    leg_font,
                    c.grayscale,
                );
                rx -= w + 7.0;
            }
            let _ = draw_legend_line_item_right(
                rx,
                y,
                "CPU",
                cpu_stroke,
                LineStyle::Solid,
                c.secondary_label,
                leg_font,
                c.grayscale,
            );
            y += LEGEND_ROW_H + 2.0;

            let range = compute_temp_range(&s.history.cpu_temp_c, &s.history.gpu_temp_c);
            let top_lbl = scale.format_temp_short(range.max);
            let mid_lbl = scale.format_temp_short(range.mid());
            let bot_lbl = scale.format_temp_short(range.min);

            let chart_box = Rect::new(CONTENT_X, y, wl.content_w, THERMAL_CHART_BOX_H);
            let plot = draw_grid_chart_frame(chart_box, &top_lbl, &mid_lbl, &bot_lbl, c);

            if !s.history.gpu_temp_c.is_empty() {
                let pts = normalize_series(&s.history.gpu_temp_c, plot, range);
                draw_area_series_styled(
                    &pts,
                    plot.bottom(),
                    gpu_col,
                    if c.grayscale { 1.4 } else { 1.3 },
                    if c.grayscale { 0.0 } else { 0.12 },
                    0.01,
                    gpu_style,
                );
            }
            if !s.history.cpu_temp_c.is_empty() {
                let pts = normalize_series(&s.history.cpu_temp_c, plot, range);
                draw_area_series_styled(
                    &pts,
                    plot.bottom(),
                    cpu_stroke,
                    1.6,
                    if c.grayscale { 0.16 } else { 0.26 },
                    0.02,
                    LineStyle::Solid,
                );
            }

            y += THERMAL_CHART_BOX_H;
        }

        // 2. Detailed Per-Sensor 2-Column Heat Grid
        y += 7.0;
        let displayed = s.sensors.len().min(MAX_DISPLAYED_SENSORS);
        if displayed > 0 {
            let col_gap = 10.0;
            let col_w = (wl.content_w - col_gap) * 0.5;
            let name_font = ns_font(9.0, FONT_WEIGHT_MEDIUM, false);
            let val_font = ns_font(9.0, FONT_WEIGHT_SEMIBOLD, true);

            for (i, sensor) in s.sensors.iter().take(displayed).enumerate() {
                let row = i / 2;
                let col = i % 2;
                let sx = CONTENT_X + col as f64 * (col_w + col_gap);
                let sy = y + row as f64 * (SENSOR_ROW_H + SENSOR_ROW_GAP);

                let val_str = scale.format_temp(sensor.temp_c);
                let val_w = 46.0;
                draw_text(
                    &sensor.name,
                    Rect::new(sx, sy, col_w - val_w - 2.0, 12.0),
                    name_font,
                    c.secondary_label,
                    TextAlign::Left,
                );
                draw_text(
                    &val_str,
                    Rect::new(sx + col_w - val_w, sy, val_w, 12.0),
                    val_font,
                    c.label,
                    TextAlign::Right,
                );

                // Horizontal rounded thermal bar
                let track = Rect::new(sx, sy + 14.5, col_w, 4.5);
                fill_rounded_rect(track, 2.25, c.track_fill);
                let ratio = thermal_fill_ratio(sensor.temp_c);
                let fill_w = (ratio * track.w).max(4.5);
                let bar_color = thermal_color(sensor.temp_c, c);
                fill_rounded_rect(Rect::new(track.x, track.y, fill_w, track.h), 2.25, bar_color);
                if c.high_contrast {
                    super::objc_helpers::stroke_rounded_rect(track, 2.25, 0.5, c.sub_border);
                }
            }
        } else {
            let empty_font = ns_font(9.5, FONT_WEIGHT_REGULAR, false);
            draw_text(
                "No additional thermal sensors reported",
                Rect::new(CONTENT_X, y, wl.content_w, SENSOR_FALLBACK_H),
                empty_font,
                c.tertiary_label,
                TextAlign::Left,
            );
        }
    }
}

// ============================================================================
// Card 4 — Memory & Swap
// ============================================================================

unsafe fn draw_memory_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let mem = &s.memory;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let summary_font = ns_font(10.0, FONT_WEIGHT_SEMIBOLD, true);
        let pill_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "MEMORY",
            Rect::new(CONTENT_X, y + 0.5, 56.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        // Rightmost color-coded Pressure Badge Pill
        let content_right = wl.content_right;
        let pill_w = if let Some(p) = mem.pressure_pct {
            let (label_txt, accent) = match pressure_level(p) {
                PressureLevel::Normal => (format!("Normal {}%", p), c.green),
                PressureLevel::Warning => (format!("Warn {}%", p), c.orange),
                PressureLevel::Critical => (format!("Crit {}%", p), c.red),
            };
            draw_pill_badge_right(
                &label_txt,
                content_right,
                y - 1.0,
                16.0,
                pill_font,
                ThemeColors::with_alpha(accent, 0.16),
                c.accent_border(accent),
                c.pill_border_w,
                c.label,
                Some(accent),
            )
        } else {
            0.0
        };

        // Used / Total RAM summary
        let summary = format!(
            "{:.1} / {:.1} GB ({:.0}%)",
            mem.ram_used_gb,
            mem.ram_total_gb,
            mem.ram_pct.clamp(0.0, 100.0)
        );
        let summary_right = if pill_w > 0.0 {
            content_right - pill_w - 6.0
        } else {
            content_right
        };
        let summary_x = CONTENT_X + 56.0;
        draw_text(
            &summary,
            Rect::new(summary_x, y, (summary_right - summary_x).max(40.0), SECTION_HEADER_H),
            summary_font,
            c.label,
            TextAlign::Right,
        );
        y += SECTION_HEADER_H + 7.0;

        // 1. Segmented Visual Memory Bar (10pt tall, clipped rounded capsule)
        let bar_rect = Rect::new(CONTENT_X, y, wl.content_w, MEM_BAR_H);
        let segs = compute_memory_segments(mem, wl.content_w);

        save_graphics_state();
        clip_rounded_rect(bar_rect, 5.0);
        fill_rounded_rect(bar_rect, 0.0, c.track_fill);

        let (wired_col, active_col, comp_col, free_col, seg_gap) = if c.grayscale {
            (
                ThemeColors::with_alpha(c.label, 0.90),
                ThemeColors::with_alpha(c.label, 0.56),
                ThemeColors::with_alpha(c.label, 0.30),
                c.tertiary_label,
                1.25,
            )
        } else {
            (c.orange, c.blue, c.purple, c.tertiary_label, 0.75)
        };

        let mut sx = CONTENT_X;
        let parts = [
            (segs.wired_w, wired_col),
            (segs.active_w, active_col),
            (segs.compressed_w, comp_col),
        ];
        for (w, col) in parts {
            if w > 0.5 {
                let draw_w = (w - seg_gap).max(1.0);
                fill_rounded_rect(Rect::new(sx, y, draw_w, MEM_BAR_H), 0.0, col);
                sx += w;
            }
        }
        restore_graphics_state();
        stroke_rounded_rect_subtle(bar_rect, 5.0, c);
        y += MEM_BAR_H + 5.0;

        // 2. 4-Item Color-Dot Legend Row
        let leg_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);
        let col_w = wl.content_w / 4.0;
        let legend_entries = [
            ("Wired", mem.wired_gb, wired_col),
            ("Active", mem.active_gb, active_col),
            ("Comp", mem.compressed_gb, comp_col),
            ("Free", mem.free_gb, free_col),
        ];
        for (i, (name, gb, dot_col)) in legend_entries.iter().enumerate() {
            let lx = CONTENT_X + i as f64 * col_w;
            draw_circle_dot(lx + 3.0, y + 6.0, 2.5, *dot_col);
            let txt = format!("{} {:.1}G", name, gb.max(0.0));
            draw_text(
                &txt,
                Rect::new(lx + 8.0, y, col_w - 9.0, MEM_LEGEND_H),
                leg_font,
                c.secondary_label,
                TextAlign::Left,
            );
        }
        y += MEM_LEGEND_H + 4.0;

        // 3. Swap & GPU VRAM Row
        let sub_font = ns_font(9.0, FONT_WEIGHT_REGULAR, true);
        let swap_str = format!(
            "Swap: {} / {}",
            format_swap_mb(mem.swap_used_mb),
            format_swap_mb(mem.swap_total_mb)
        );
        let vram_str = match (mem.gpu_vram_in_use_gb, mem.gpu_vram_alloc_gb) {
            (Some(used), Some(alloc)) if alloc > 0.01 => {
                format!("VRAM: {:.1} / {:.1} GB", used, alloc)
            }
            (Some(used), _) => format!("VRAM: {:.1} GB", used),
            _ => String::new(),
        };

        if vram_str.is_empty() {
            draw_text(
                &swap_str,
                Rect::new(CONTENT_X, y, wl.content_w, MEM_SWAP_ROW_H),
                sub_font,
                c.secondary_label,
                TextAlign::Left,
            );
        } else {
            draw_text(
                &swap_str,
                Rect::new(CONTENT_X, y, wl.content_w * 0.54, MEM_SWAP_ROW_H),
                sub_font,
                c.secondary_label,
                TextAlign::Left,
            );
            draw_text(
                &vram_str,
                Rect::new(
                    CONTENT_X + wl.content_w * 0.54,
                    y,
                    wl.content_w * 0.46,
                    MEM_SWAP_ROW_H,
                ),
                sub_font,
                c.secondary_label,
                TextAlign::Right,
            );
        }
        y += MEM_SWAP_ROW_H;

        // 4. Memory & Pressure History Area Chart
        if s.visibility.show_charts {
            y += 7.0;
            let cl_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);
            draw_text(
                "Memory & Pressure History",
                Rect::new(CONTENT_X, y, 150.0, LEGEND_ROW_H),
                cl_font,
                c.tertiary_label,
                TextAlign::Left,
            );

            let pressure_col = match mem.pressure_pct.map(pressure_level) {
                Some(PressureLevel::Critical) => c.red,
                Some(PressureLevel::Warning) => c.orange,
                _ => c.green,
            };

            let pres_col = if c.grayscale { c.teal } else { pressure_col };
            let pres_style = if c.grayscale {
                LineStyle::Dashed
            } else {
                LineStyle::Solid
            };

            let mut rx = wl.content_right;
            if !s.history.memory_pressure.is_empty() {
                let w = draw_legend_line_item_right(
                    rx,
                    y,
                    "Pressure",
                    pres_col,
                    pres_style,
                    c.secondary_label,
                    cl_font,
                    c.grayscale,
                );
                rx -= w + 7.0;
            }
            let _ = draw_legend_line_item_right(
                rx,
                y,
                "RAM",
                c.blue,
                LineStyle::Solid,
                c.secondary_label,
                cl_font,
                c.grayscale,
            );
            y += LEGEND_ROW_H + 2.0;

            let chart_box = Rect::new(CONTENT_X, y, wl.content_w, MEM_CHART_BOX_H);
            let plot = draw_grid_chart_frame(chart_box, "100%", "50%", "0%", c);

            if !s.history.ram_pct.is_empty() {
                let pts = normalize_series(&s.history.ram_pct, plot, ChartRange::PERCENT);
                draw_area_series_styled(
                    &pts,
                    plot.bottom(),
                    c.blue,
                    1.5,
                    if c.grayscale { 0.16 } else { 0.24 },
                    0.02,
                    LineStyle::Solid,
                );
            }
            if !s.history.memory_pressure.is_empty() {
                let pts = normalize_series(&s.history.memory_pressure, plot, ChartRange::PERCENT);
                draw_area_series_styled(
                    &pts,
                    plot.bottom(),
                    pres_col,
                    if c.grayscale { 1.4 } else { 1.3 },
                    if c.grayscale { 0.0 } else { 0.14 },
                    0.01,
                    pres_style,
                );
            }
        }
    }
}

unsafe fn stroke_rounded_rect_subtle(rect: Rect, radius: f64, c: &ThemeColors) {
    unsafe {
        super::objc_helpers::stroke_rounded_rect(
            rect,
            radius,
            c.sub_border_w,
            c.sub_border,
        );
    }
}

// ============================================================================
// Card 5 — Power & Activity
// ============================================================================

unsafe fn draw_activity_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let act = &s.activity;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let summary_font = ns_font(10.0, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "POWER & ACTIVITY",
            Rect::new(CONTENT_X, y, 126.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let power_summary = format!("SoC {:.1} W • Sys {:.1} W", act.soc_power_w, act.sys_power_w);
        draw_text(
            &power_summary,
            Rect::new(
                CONTENT_X + 126.0,
                y - 0.5,
                wl.content_w - 126.0,
                SECTION_HEADER_H,
            ),
            summary_font,
            c.label,
            TextAlign::Right,
        );
        y += SECTION_HEADER_H + 6.0;

        // 1. Power Rails Pill Row (`CPU`, `GPU`, `ANE`, `RAM`, optional `DC IN`)
        let mut rails: Vec<(&str, String, Id)> = vec![
            ("CPU", format!("{:.1}W", act.cpu_power_w), c.blue),
            ("GPU", format!("{:.1}W", act.gpu_power_w), c.purple),
            ("ANE", format!("{:.1}W", act.ane_power_w), c.teal),
            ("RAM", format!("{:.1}W", act.ram_power_w), c.indigo),
        ];
        if let Some(dc) = act.dc_in_power_w {
            rails.push(("DC IN", format!("{:.1}W", dc), c.orange));
        }

        let gap = 4.0;
        let pill_w = (wl.content_w - gap * (rails.len() - 1) as f64) / rails.len() as f64;
        let rail_lbl_font = ns_font(7.5, FONT_WEIGHT_BOLD, false);
        let rail_val_font = ns_font(9.5, FONT_WEIGHT_SEMIBOLD, true);

        for (i, (lbl, val, accent)) in rails.iter().enumerate() {
            let rx = CONTENT_X + i as f64 * (pill_w + gap);
            let pill_rect = Rect::new(rx, y, pill_w, ACTIVITY_RAILS_H);
            fill_and_stroke_rounded_rect(
                pill_rect,
                5.0,
                c.pill_bg,
                c.accent_border(*accent),
                c.pill_border_w,
            );
            draw_text(
                lbl,
                Rect::new(rx + 2.0, y + 3.0, pill_w - 4.0, 10.0),
                rail_lbl_font,
                c.tertiary_label,
                TextAlign::Center,
            );
            draw_text(
                val,
                Rect::new(rx + 2.0, y + 13.5, pill_w - 4.0, 12.0),
                rail_val_font,
                c.label,
                TextAlign::Center,
            );
        }
        y += ACTIVITY_RAILS_H;

        // 2. Mini SoC Power Sparkline
        if s.visibility.show_charts {
            y += 6.0;
            let box_rect = Rect::new(CONTENT_X, y, wl.content_w, ACTIVITY_POWER_SPARK_H);
            fill_and_stroke_rounded_rect(
                box_rect,
                5.5,
                c.chart_bg,
                c.sub_border,
                c.sub_border_w,
            );

            let range = compute_power_range(&s.history.soc_power_w);
            let peak = s
                .history
                .soc_power_w
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(act.soc_power_w, f32::max);

            let mini_lbl_font = ns_font(8.0, FONT_WEIGHT_BOLD, false);
            let mini_val_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);
            draw_text(
                "SoC POWER",
                Rect::new(CONTENT_X + 7.0, y + 4.5, 62.0, 10.0),
                mini_lbl_font,
                c.tertiary_label,
                TextAlign::Left,
            );
            let pk_str = format!("Pk {:.1} W", peak);
            draw_text(
                &pk_str,
                Rect::new(CONTENT_X + 7.0, y + 16.0, 62.0, 11.0),
                mini_val_font,
                c.secondary_label,
                TextAlign::Left,
            );

            let plot = Rect::new(
                CONTENT_X + 72.0,
                y + 4.5,
                wl.content_w - 78.0,
                ACTIVITY_POWER_SPARK_H - 9.0,
            );
            draw_line(
                Point {
                    x: plot.x,
                    y: plot.y + plot.h * 0.5,
                },
                Point {
                    x: plot.right(),
                    y: plot.y + plot.h * 0.5,
                },
                c.divider_w,
                c.grid_line,
                true,
            );
            if !s.history.soc_power_w.is_empty() {
                let pts = normalize_series(&s.history.soc_power_w, plot, range);
                draw_area_series(&pts, plot.bottom(), c.orange, 1.45, 0.28, 0.02);
            }
            y += ACTIVITY_POWER_SPARK_H;
        }

        // 3. Hardware Status Row — Fans & Battery
        y += 7.0;
        draw_line(
            Point {
                x: CONTENT_X,
                y: y - 3.5,
            },
            Point {
                x: wl.content_right,
                y: y - 3.5,
            },
            c.divider_w,
            c.grid_line,
            false,
        );

        let hw_font = ns_font(9.0, FONT_WEIGHT_MEDIUM, true);
        let fan_text = if act.fans.is_empty() {
            "Fans: Fanless / Silent".to_string()
        } else if act.fans.len() == 1 {
            format!("{}: {} RPM", act.fans[0].name, act.fans[0].rpm)
        } else {
            let max_rpm = act.fans.iter().map(|f| f.rpm).max().unwrap_or(0);
            format!("Fans ({}): {} RPM", act.fans.len(), max_rpm)
        };
        let fan_dot = if act.fans.iter().any(|f| f.rpm > 0) {
            c.teal
        } else {
            c.tertiary_label
        };
        draw_circle_dot(CONTENT_X + 3.0, y + 6.5, 2.5, fan_dot);
        draw_text(
            &fan_text,
            Rect::new(CONTENT_X + 9.0, y + 1.0, wl.content_w * 0.47 - 9.0, ACTIVITY_HW_ROW_H),
            hw_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let (bat_text, bat_dot) = if let Some(pct) = act.battery_percent {
            let state = if act.battery_charging {
                "Charging"
            } else if act.battery_plugged {
                "Plugged"
            } else {
                "Battery"
            };
            let dot = if act.battery_charging {
                c.green
            } else if pct <= 20 {
                c.red
            } else {
                c.blue
            };
            (format!("Battery: {}% • {}", pct, state), dot)
        } else {
            ("Power: AC Power".to_string(), c.green)
        };
        let bat_w = measure_text_width(&bat_text, hw_font).ceil().min(wl.content_w * 0.50);
        let bat_x = wl.content_right - bat_w;
        draw_circle_dot(bat_x - 5.5, y + 6.5, 2.5, bat_dot);
        draw_text(
            &bat_text,
            Rect::new(bat_x, y + 1.0, bat_w + 1.0, ACTIVITY_HW_ROW_H),
            hw_font,
            c.secondary_label,
            TextAlign::Right,
        );
        y += ACTIVITY_HW_ROW_H;

        // 3b. Extended Battery Health & USB-PD Charging Sub-Row
        if let Some(ref bd) = act.battery_details {
            y += 5.0;
            let bar_rect = Rect::new(CONTENT_X, y, wl.content_w, ACTIVITY_BAT_HEALTH_H);
            fill_and_stroke_rounded_rect(
                bar_rect,
                4.5,
                c.chart_bg,
                c.sub_border,
                c.sub_border_w,
            );

            let sub_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, true);
            let health_dot = match bd.health_pct {
                Some(h) if h < 75.0 => c.red,
                Some(h) if h < 85.0 => c.orange,
                _ => c.green,
            };
            draw_circle_dot(CONTENT_X + 7.5, y + ACTIVITY_BAT_HEALTH_H * 0.5, 2.3, health_dot);

            let mut left_parts = Vec::new();
            if let Some(h) = bd.health_pct {
                left_parts.push(format!("Health {:.0}%", h));
            }
            if let Some(cyc) = bd.cycle_count {
                left_parts.push(format!("{} cyc", cyc));
            }
            if left_parts.is_empty() {
                left_parts.push("Smart Battery".to_string());
            }
            let left_str = left_parts.join(" • ");
            draw_text(
                &left_str,
                Rect::new(
                    CONTENT_X + 13.0,
                    y + 3.5,
                    wl.content_w * 0.48 - 13.0,
                    12.0,
                ),
                sub_font,
                c.secondary_label,
                TextAlign::Left,
            );

            let mut right_parts = Vec::new();
            if act.battery_charging {
                if let Some(mins) = bd.time_to_full_mins {
                    right_parts.push(format!("{} to full", format_minutes_short(mins)));
                }
            } else if !act.battery_plugged {
                if let Some(mins) = bd.time_to_empty_mins {
                    right_parts.push(format!("{} left", format_minutes_short(mins)));
                }
            } else if bd.fully_charged {
                right_parts.push("Full".to_string());
            }
            if let Some(w) = bd.adapter_watts {
                right_parts.push(format!("{}W PD", w));
            }
            if let Some(net_w) = bd.net_power_w {
                if net_w.abs() >= 0.3 {
                    right_parts.push(format!("{:+.1}W", net_w));
                }
            }
            let right_str = right_parts.join(" • ");
            if !right_str.is_empty() {
                draw_text(
                    &right_str,
                    Rect::new(
                        CONTENT_X + wl.content_w * 0.45,
                        y + 3.5,
                        wl.content_w * 0.55 - 6.0,
                        12.0,
                    ),
                    sub_font,
                    c.label,
                    TextAlign::Right,
                );
            }

            y += ACTIVITY_BAT_HEALTH_H;
        }
        y += 6.0;

        // 4. Disk I/O Row + Compact Mini-Sparkline
        draw_io_sparkline_row(
            y,
            wl.content_w,
            "DISK I/O",
            "R",
            "W",
            &format!(
                "R {} • W {}",
                format_rate_compact(act.disk_read_bps),
                format_rate_compact(act.disk_write_bps)
            ),
            &s.history.disk_read_bps,
            &s.history.disk_write_bps,
            c.blue,
            c.orange,
            s.visibility.show_charts,
            c,
        );
        y += ACTIVITY_IO_ROW_H + ACTIVITY_IO_GAP;

        // 5. Network Row + Compact Mini-Sparkline
        draw_io_sparkline_row(
            y,
            wl.content_w,
            "NETWORK",
            "↓",
            "↑",
            &format!(
                "↓ {} • ↑ {}",
                format_rate_compact(act.net_in_bps),
                format_rate_compact(act.net_out_bps)
            ),
            &s.history.net_in_bps,
            &s.history.net_out_bps,
            c.green,
            c.purple,
            s.visibility.show_charts,
            c,
        );
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_io_sparkline_row(
    y: f64,
    content_w: f64,
    title: &str,
    primary_tag: &str,
    secondary_tag: &str,
    rates_text: &str,
    primary_series: &[f32],
    secondary_series: &[f32],
    primary_color: Id,
    secondary_color: Id,
    show_sparkline: bool,
    c: &ThemeColors,
) {
    unsafe {
        let title_font = ns_font(8.0, FONT_WEIGHT_BOLD, false);
        let tag_font = ns_font(7.5, FONT_WEIGHT_MEDIUM, false);
        let rate_font = ns_font(9.0, FONT_WEIGHT_SEMIBOLD, true);

        let text_w = if show_sparkline { 174.0 } else { content_w };
        draw_text(
            title,
            Rect::new(CONTENT_X, y + 0.5, 58.0, 10.0),
            title_font,
            c.tertiary_label,
            TextAlign::Left,
        );

        let (p_col, s_col) = if c.grayscale {
            (c.blue, c.teal)
        } else {
            (primary_color, secondary_color)
        };

        // Compact color-coded dots or dashed/solid swatches for the dual sparkline right next to the title
        if show_sparkline {
            if c.grayscale {
                let mut lx = CONTENT_X + 58.0;
                draw_line_swatch(lx, y + 5.0, 10.0, 1.35, p_col, LineStyle::Solid);
                draw_text(
                    primary_tag,
                    Rect::new(lx + 12.5, y + 0.5, 13.0, 10.0),
                    tag_font,
                    c.tertiary_label,
                    TextAlign::Left,
                );
                lx += 26.0;
                draw_line_swatch(lx, y + 5.0, 10.0, 1.3, s_col, LineStyle::Dashed);
                draw_text(
                    secondary_tag,
                    Rect::new(lx + 12.5, y + 0.5, 13.0, 10.0),
                    tag_font,
                    c.tertiary_label,
                    TextAlign::Left,
                );
            } else {
                let mut lx = CONTENT_X + 60.0;
                draw_circle_dot(lx, y + 5.0, 2.0, p_col);
                draw_text(
                    primary_tag,
                    Rect::new(lx + 4.0, y + 0.5, 14.0, 10.0),
                    tag_font,
                    c.tertiary_label,
                    TextAlign::Left,
                );
                lx += 18.0;
                draw_circle_dot(lx, y + 5.0, 2.0, s_col);
                draw_text(
                    secondary_tag,
                    Rect::new(lx + 4.0, y + 0.5, 14.0, 10.0),
                    tag_font,
                    c.tertiary_label,
                    TextAlign::Left,
                );
            }
        }

        draw_text(
            rates_text,
            Rect::new(CONTENT_X, y + 11.0, text_w, 12.5),
            rate_font,
            c.label,
            TextAlign::Left,
        );

        if show_sparkline {
            let spark_w = content_w - text_w - 6.0;
            let spark_box = Rect::new(CONTENT_X + text_w + 6.0, y + 1.0, spark_w, ACTIVITY_IO_ROW_H - 2.0);
            fill_and_stroke_rounded_rect(
                spark_box,
                4.5,
                c.chart_bg,
                c.sub_border,
                c.sub_border_w,
            );

            let plot = Rect::new(
                spark_box.x + 3.0,
                spark_box.y + 3.0,
                spark_box.w - 6.0,
                spark_box.h - 6.0,
            );
            let range = compute_rate_range(primary_series, secondary_series);

            if c.grayscale {
                if !secondary_series.is_empty() {
                    let pts = normalize_series(secondary_series, plot, range);
                    draw_area_series_styled(&pts, plot.bottom(), s_col, 1.25, 0.0, 0.0, LineStyle::Dashed);
                }
                if !primary_series.is_empty() {
                    let pts = normalize_series(primary_series, plot, range);
                    draw_area_series_styled(&pts, plot.bottom(), p_col, 1.35, 0.16, 0.02, LineStyle::Solid);
                }
            } else {
                if !secondary_series.is_empty() {
                    let pts = normalize_series(secondary_series, plot, range);
                    draw_area_series(&pts, plot.bottom(), s_col, 1.1, 0.14, 0.01);
                }
                if !primary_series.is_empty() {
                    let pts = normalize_series(primary_series, plot, range);
                    draw_area_series(&pts, plot.bottom(), p_col, 1.35, 0.24, 0.02);
                }
            }
        }
    }
}

// ============================================================================
// Card 6 — Lazy Top Processes (CPU & RAM)
// ============================================================================

unsafe fn draw_processes_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let summary_font = ns_font(9.5, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "TOP PROCESSES",
            Rect::new(CONTENT_X, y, 130.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );
        draw_text(
            "CPU  •  MEMORY",
            Rect::new(
                CONTENT_X + 130.0,
                y - 0.5,
                wl.content_w - 130.0,
                SECTION_HEADER_H,
            ),
            summary_font,
            c.tertiary_label,
            TextAlign::Right,
        );
        y += SECTION_HEADER_H + 5.0;

        let col_gap = 10.0;
        let col_w = (wl.content_w - col_gap) * 0.5;
        let left_x = CONTENT_X;
        let right_x = CONTENT_X + col_w + col_gap;

        // Subtle center column divider
        let mid_x = CONTENT_X + col_w + col_gap * 0.5;
        let bottom_y = (view_h - CARD_OUTER_Y - CARD_PAD_Y).max(y + 12.0);
        draw_line(
            Point { x: mid_x, y },
            Point { x: mid_x, y: bottom_y },
            c.divider_w,
            c.grid_line,
            false,
        );

        let sub_font = ns_font(7.5, FONT_WEIGHT_BOLD, false);
        draw_text(
            "TOP CPU",
            Rect::new(left_x, y, col_w, PROCESS_SUBHEADER_H),
            sub_font,
            c.tertiary_label,
            TextAlign::Left,
        );
        draw_text(
            "TOP RAM",
            Rect::new(right_x, y, col_w, PROCESS_SUBHEADER_H),
            sub_font,
            c.tertiary_label,
            TextAlign::Left,
        );
        y += PROCESS_SUBHEADER_H + 3.0;

        let name_font = ns_font(9.0, FONT_WEIGHT_MEDIUM, false);
        let val_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);

        let max_cpu = s
            .top_cpu_processes
            .iter()
            .take(MAX_DISPLAYED_PROCESSES)
            .map(|p| p.cpu_pct)
            .fold(100.0_f32, f32::max)
            .max(1.0);

        if s.top_cpu_processes.is_empty() {
            let msg = if s.processes_warming_up {
                "Sampling CPU…"
            } else {
                "No CPU data"
            };
            draw_text(
                msg,
                Rect::new(left_x, y + 1.0, col_w, PROCESS_ROW_H),
                name_font,
                c.tertiary_label,
                TextAlign::Left,
            );
        } else {
            for (i, proc_item) in s
                .top_cpu_processes
                .iter()
                .take(MAX_DISPLAYED_PROCESSES)
                .enumerate()
            {
                let ry = y + i as f64 * (PROCESS_ROW_H + PROCESS_ROW_GAP);
                let ratio = (proc_item.cpu_pct / max_cpu).clamp(0.05, 1.0) as f64;
                let bar_col = if proc_item.cpu_pct >= 80.0 {
                    c.orange
                } else {
                    c.blue
                };
                let row_rect = Rect::new(left_x, ry, col_w * ratio, PROCESS_ROW_H);
                if c.high_contrast {
                    fill_and_stroke_rounded_rect(
                        row_rect,
                        3.0,
                        ThemeColors::with_alpha(bar_col, 0.18),
                        ThemeColors::with_alpha(bar_col, 0.42),
                        0.6,
                    );
                } else {
                    fill_rounded_rect(
                        row_rect,
                        3.0,
                        ThemeColors::with_alpha(bar_col, 0.16),
                    );
                }

                let val_w = 38.0;
                let pct_str = if proc_item.cpu_pct >= 100.0 {
                    format!("{:.0}%", proc_item.cpu_pct.round())
                } else {
                    format!("{:.1}%", proc_item.cpu_pct)
                };
                draw_text(
                    &proc_item.name,
                    Rect::new(left_x + 4.0, ry + 1.5, col_w - val_w - 6.0, 11.5),
                    name_font,
                    c.label,
                    TextAlign::Left,
                );
                draw_text(
                    &pct_str,
                    Rect::new(left_x + col_w - val_w - 2.0, ry + 1.5, val_w, 11.5),
                    val_font,
                    c.secondary_label,
                    TextAlign::Right,
                );
            }
        }

        let max_mem = s
            .top_ram_processes
            .iter()
            .take(MAX_DISPLAYED_PROCESSES)
            .map(|p| p.mem_bytes)
            .max()
            .unwrap_or(1)
            .max(1) as f64;

        if s.top_ram_processes.is_empty() {
            draw_text(
                "No memory data",
                Rect::new(right_x, y + 1.0, col_w, PROCESS_ROW_H),
                name_font,
                c.tertiary_label,
                TextAlign::Left,
            );
        } else {
            for (i, proc_item) in s
                .top_ram_processes
                .iter()
                .take(MAX_DISPLAYED_PROCESSES)
                .enumerate()
            {
                let ry = y + i as f64 * (PROCESS_ROW_H + PROCESS_ROW_GAP);
                let ratio = (proc_item.mem_bytes as f64 / max_mem).clamp(0.05, 1.0);
                let row_rect = Rect::new(right_x, ry, col_w * ratio, PROCESS_ROW_H);
                if c.high_contrast {
                    fill_and_stroke_rounded_rect(
                        row_rect,
                        3.0,
                        ThemeColors::with_alpha(c.purple, 0.18),
                        ThemeColors::with_alpha(c.purple, 0.42),
                        0.6,
                    );
                } else {
                    fill_rounded_rect(
                        row_rect,
                        3.0,
                        ThemeColors::with_alpha(c.purple, 0.16),
                    );
                }

                let val_w = 36.0;
                let mem_str = format_mem_short(proc_item.mem_bytes);
                draw_text(
                    &proc_item.name,
                    Rect::new(right_x + 4.0, ry + 1.5, col_w - val_w - 6.0, 11.5),
                    name_font,
                    c.label,
                    TextAlign::Left,
                );
                draw_text(
                    &mem_str,
                    Rect::new(right_x + col_w - val_w - 2.0, ry + 1.5, val_w, 11.5),
                    val_font,
                    c.secondary_label,
                    TextAlign::Right,
                );
            }
        }
    }
}

// ============================================================================
// Card 7 — 5-Minute Forecast & Actual-vs-Predicted Comparison
// ============================================================================

fn forecast_val_to_y(v: f32, plot: Rect, range: ChartRange) -> f64 {
    let span = (range.max - range.min).max(1e-6);
    let safe = if v.is_finite() { v } else { range.min };
    let norm = ((safe - range.min) / span).clamp(0.0, 1.0) as f64;
    plot.y + (1.0 - norm) * plot.h
}

fn forecast_trend(delta: f32, threshold: f32, c: &ThemeColors) -> (&'static str, Id) {
    if !delta.is_finite() || delta.abs() < threshold {
        ("→", c.tertiary_label)
    } else if delta > 0.0 {
        ("↑", c.orange)
    } else {
        ("↓", c.green)
    }
}

/// Fills a closed band polygon bounded by `upper` (left-to-right) and `lower` (right-to-left).
unsafe fn fill_band_polygon(upper: &[Point], lower: &[Point], fill_color: Id) {
    let n = upper.len().min(lower.len());
    if n < 2 {
        return;
    }
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let path: Id = msg_send![bp_cls, bezierPath];
        let _: () = msg_send![path, moveToPoint: NSPoint { x: upper[0].x, y: upper[0].y }];
        for p in &upper[1..n] {
            let _: () = msg_send![path, lineToPoint: NSPoint { x: p.x, y: p.y }];
        }
        for p in lower[..n].iter().rev() {
            let _: () = msg_send![path, lineToPoint: NSPoint { x: p.x, y: p.y }];
        }
        let _: () = msg_send![path, closePath];
        let _: () = msg_send![fill_color, setFill];
        let _: () = msg_send![path, fill];
    }
}

unsafe fn draw_forecast_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let f = &s.forecast;
        let scale = s.temp_scale;

        // 1. Header Row (`5-MIN FORECAST` + Status/MAE Pill + `+5m` Horizon Pill)
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let pill_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "5-MIN FORECAST",
            Rect::new(CONTENT_X, y + 0.5, 112.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let pill_h = 16.0;
        let pill_y = y - 1.0;

        // Rightmost pill: `+5m` Horizon badge
        let horizon_w = draw_pill_badge_right(
            "+5m",
            wl.content_right,
            pill_y,
            pill_h,
            pill_font,
            ThemeColors::with_alpha(c.blue, 0.14),
            c.accent_border(c.blue),
            c.pill_border_w,
            c.blue,
            None,
        );

        // Status / Accuracy pill left of `+5m`
        let (status_txt, status_accent) = if f.matured_pairs > 0 {
            match f.cpu_load.mae {
                Some(mae) if mae.is_finite() => {
                    let accent = if mae <= 5.0 {
                        c.green
                    } else if mae <= 10.0 {
                        c.orange
                    } else {
                        c.red
                    };
                    (format!("MAE {:.1}%", mae), accent)
                }
                _ => ("Active".to_string(), c.green),
            }
        } else {
            let mins = (f.elapsed_secs / 60).min(5);
            if mins == 0 {
                ("Warming <1m/5m".to_string(), c.amber)
            } else {
                (format!("Warming {}m/5m", mins), c.teal)
            }
        };

        let _ = draw_pill_badge_right(
            &status_txt,
            wl.content_right - horizon_w - 4.5,
            pill_y,
            pill_h,
            pill_font,
            ThemeColors::with_alpha(status_accent, 0.16),
            c.accent_border(status_accent),
            c.pill_border_w,
            c.label,
            Some(status_accent),
        );
        y += SECTION_HEADER_H + 6.0;

        // 2. Four Forecast Summary Tiles (`CPU`, `TEMP`, `RAM`, `SOC`)
        let (cpu_arr, cpu_arr_col) = forecast_trend(f.cpu_load.delta_5m, 1.5, c);
        let cpu_val = format!(
            "{:.0}→{:.0}%",
            f.cpu_load.current.clamp(0.0, 100.0).round(),
            f.cpu_load.predicted_5m.clamp(0.0, 100.0).round()
        );
        let cpu_sub = match f.cpu_load.mae {
            Some(m) if m.is_finite() => format!("±{:.1}%", m),
            _ => "calibr.".to_string(),
        };

        let (temp_arr, temp_arr_col, temp_val, temp_sub) = match &f.cpu_temp_c {
            Some(t) => {
                let (arr, col) = forecast_trend(t.delta_5m, 0.8, c);
                let val = format!(
                    "{:.0}→{:.0}°",
                    scale.convert(t.current).round(),
                    scale.convert(t.predicted_5m).round()
                );
                let sub = match t.mae {
                    Some(m) if m.is_finite() => format!("±{:.1}°", scale.convert_delta(m)),
                    _ => "calibr.".to_string(),
                };
                (arr, col, val, sub)
            }
            None => ("→", c.tertiary_label, "--".to_string(), "n/a".to_string()),
        };

        let (ram_arr, ram_arr_col) = forecast_trend(f.ram_pct.delta_5m, 0.8, c);
        let ram_val = format!(
            "{:.0}→{:.0}%",
            f.ram_pct.current.clamp(0.0, 100.0).round(),
            f.ram_pct.predicted_5m.clamp(0.0, 100.0).round()
        );
        let ram_sub = match f.ram_pct.mae {
            Some(m) if m.is_finite() => format!("±{:.1}%", m),
            _ => "calibr.".to_string(),
        };

        let (soc_arr, soc_arr_col) = forecast_trend(f.soc_power_w.delta_5m, 0.4, c);
        let soc_val = format!(
            "{:.1}→{:.1}W",
            f.soc_power_w.current.max(0.0),
            f.soc_power_w.predicted_5m.max(0.0)
        );
        let soc_sub = match f.soc_power_w.mae {
            Some(m) if m.is_finite() => format!("±{:.1}W", m),
            _ => "calibr.".to_string(),
        };

        let tiles = [
            ("CPU", cpu_arr, cpu_arr_col, cpu_val, cpu_sub, c.blue),
            ("TEMP", temp_arr, temp_arr_col, temp_val, temp_sub, c.orange),
            ("RAM", ram_arr, ram_arr_col, ram_val, ram_sub, c.purple),
            ("SOC", soc_arr, soc_arr_col, soc_val, soc_sub, c.teal),
        ];

        let gap = 4.0;
        let tile_w = (wl.content_w - gap * (tiles.len() - 1) as f64) / tiles.len() as f64;
        let tile_lbl_font = ns_font(7.5, FONT_WEIGHT_BOLD, false);
        let tile_arr_font = ns_font(8.5, FONT_WEIGHT_BOLD, false);
        let tile_val_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);
        let tile_sub_font = ns_font(7.5, FONT_WEIGHT_REGULAR, true);

        for (i, (lbl, arr, arr_col, val, sub, accent)) in tiles.iter().enumerate() {
            let tx = CONTENT_X + i as f64 * (tile_w + gap);
            let tile_rect = Rect::new(tx, y, tile_w, FORECAST_TILES_H);
            fill_and_stroke_rounded_rect(
                tile_rect,
                5.0,
                c.pill_bg,
                c.accent_border(*accent),
                c.pill_border_w,
            );
            draw_text(
                lbl,
                Rect::new(tx + 5.0, y + 3.0, (tile_w - 19.0).max(20.0), 10.0),
                tile_lbl_font,
                c.tertiary_label,
                TextAlign::Left,
            );
            draw_text(
                arr,
                Rect::new(tx + tile_w - 15.0, y + 2.0, 11.0, 11.0),
                tile_arr_font,
                *arr_col,
                TextAlign::Right,
            );
            draw_text(
                val,
                Rect::new(tx + 2.0, y + 13.5, tile_w - 4.0, 12.0),
                tile_val_font,
                c.label,
                TextAlign::Center,
            );
            draw_text(
                sub,
                Rect::new(tx + 2.0, y + 25.5, tile_w - 4.0, 10.0),
                tile_sub_font,
                c.tertiary_label,
                TextAlign::Center,
            );
        }
        y += FORECAST_TILES_H;

        // 3. Dual-Zone Forecast vs Actual Comparison Charts
        if s.visibility.show_charts {
            // Chart 1: CPU Load Forecast vs Actual (`0%..100%`)
            y += 7.0;
            draw_forecast_comparison_chart(
                y,
                wl,
                "CPU Load",
                &f.cpu_timeline,
                ChartRange::PERCENT,
                "100%",
                "50%",
                "0%",
                c.blue,
                c.teal,
                c.indigo,
                c,
            );
            y += LEGEND_ROW_H + 2.0 + FORECAST_CHART_BOX_H + FORECAST_XAXIS_H;

            // Chart 2: CPU Temp Forecast vs Actual (auto-scaled, formatted with `s.temp_scale`)
            if has_forecast_temp_chart(s) {
                y += 6.0;
                let temp_range = compute_forecast_temp_range(&f.temp_timeline);
                let top_lbl = scale.format_temp_short(temp_range.max);
                let mid_lbl = scale.format_temp_short(temp_range.mid());
                let bot_lbl = scale.format_temp_short(temp_range.min);
                draw_forecast_comparison_chart(
                    y,
                    wl,
                    "CPU Temp",
                    &f.temp_timeline,
                    temp_range,
                    &top_lbl,
                    &mid_lbl,
                    &bot_lbl,
                    c.orange,
                    c.purple,
                    c.amber,
                    c,
                );
                y += LEGEND_ROW_H + 2.0 + FORECAST_CHART_BOX_H + FORECAST_XAXIS_H;
            }
        }

        // 4. Compact Accuracy / Horizon Footer Strip
        y += 6.0;
        draw_line(
            Point {
                x: CONTENT_X,
                y: y - 3.0,
            },
            Point {
                x: wl.content_right,
                y: y - 3.0,
            },
            c.divider_w,
            c.grid_line,
            false,
        );

        let maturity = if f.comparison_lag_secs >= 300 {
            "vs 5m-ago forecast".to_string()
        } else if f.comparison_lag_secs >= 60 {
            format!("vs {}m-ago (warming)", f.comparison_lag_secs / 60)
        } else if f.comparison_lag_secs > 0 {
            format!("vs {}s-ago (warming)", f.comparison_lag_secs)
        } else {
            "Warming up (<1m)".to_string()
        };
        let algo = if f.algorithm_name.trim().is_empty() {
            "Holt Damped"
        } else {
            f.algorithm_name.as_str()
        };

        let left_font = ns_font(8.0, FONT_WEIGHT_MEDIUM, true);
        let right_font = ns_font(8.0, FONT_WEIGHT_MEDIUM, false);
        draw_text(
            &maturity,
            Rect::new(CONTENT_X, y + 1.0, wl.content_w * 0.48, FORECAST_FOOTER_H - 1.0),
            left_font,
            c.tertiary_label,
            TextAlign::Left,
        );
        draw_text(
            algo,
            Rect::new(
                CONTENT_X + wl.content_w * 0.48,
                y + 1.0,
                wl.content_w * 0.52,
                FORECAST_FOOTER_H - 1.0,
            ),
            right_font,
            c.secondary_label,
            TextAlign::Right,
        );
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_forecast_comparison_chart(
    y: f64,
    wl: CardWidthLayout,
    title: &str,
    series: &ForecastTimelineSeries,
    range: ChartRange,
    top_lbl: &str,
    mid_lbl: &str,
    bot_lbl: &str,
    actual_color: Id,
    past_pred_color: Id,
    future_color: Id,
    c: &ThemeColors,
) {
    unsafe {
        // 1. Legend Row (always line-style swatches so Solid / Dashed / DashDot stay obvious in all themes)
        let leg_font = ns_font(8.0, FONT_WEIGHT_MEDIUM, true);
        draw_text(
            title,
            Rect::new(CONTENT_X, y, 76.0, LEGEND_ROW_H),
            leg_font,
            c.tertiary_label,
            TextAlign::Left,
        );

        let mut rx = wl.content_right;
        let w_fut = draw_legend_line_item_right(
            rx,
            y,
            "+5m Fcst",
            future_color,
            LineStyle::DashDot,
            c.secondary_label,
            leg_font,
            true,
        );
        rx -= w_fut + 6.0;

        let w_pred = draw_legend_line_item_right(
            rx,
            y,
            "Pred (Past)",
            past_pred_color,
            LineStyle::Dashed,
            c.secondary_label,
            leg_font,
            true,
        );
        rx -= w_pred + 6.0;

        let _ = draw_legend_line_item_right(
            rx,
            y,
            "Actual",
            actual_color,
            LineStyle::Solid,
            c.secondary_label,
            leg_font,
            true,
        );

        // 2. Dual-Zone Chart Frame (`Past -5m..NOW | Future NOW..+5m`)
        let box_y = y + LEGEND_ROW_H + 2.0;
        let chart_box = Rect::new(CONTENT_X, box_y, wl.content_w, FORECAST_CHART_BOX_H);
        fill_and_stroke_rounded_rect(
            chart_box,
            5.5,
            c.chart_bg,
            c.sub_border,
            c.sub_border_w,
        );

        let axis_font = ns_font(7.5, FONT_WEIGHT_REGULAR, true);
        let axis_w = 27.0;
        let plot_x = chart_box.x + axis_w + 4.0;
        let plot_w = (chart_box.w - axis_w - 9.0).max(20.0);
        let plot_y = chart_box.y + 11.0;
        let plot_h = (chart_box.h - 17.0).max(16.0);
        let plot = Rect::new(plot_x, plot_y, plot_w, plot_h);
        let now_x = plot.x + plot.w * 0.5;

        // Subtle shading on right half (`NOW .. +5m`) to distinguish future projection zone
        fill_rounded_rect(
            Rect::new(now_x, plot.y, plot.right() - now_x, plot.h),
            0.0,
            ThemeColors::with_alpha(c.label, 0.03),
        );

        // Horizontal Y-axis grid lines & labels
        let ys = [plot.y, plot.y + plot.h * 0.5, plot.bottom()];
        let labels = [top_lbl, mid_lbl, bot_lbl];
        for (i, (&gy, lbl)) in ys.iter().zip(labels.iter()).enumerate() {
            let dashed = i == 1;
            draw_line(
                Point { x: plot.x, y: gy },
                Point {
                    x: plot.right(),
                    y: gy,
                },
                c.divider_w,
                c.grid_line,
                dashed,
            );
            draw_text(
                lbl,
                Rect::new(chart_box.x + 2.0, gy - 5.0, axis_w, 10.0),
                axis_font,
                c.tertiary_label,
                TextAlign::Right,
            );
        }

        // Vertical `NOW` divider line + subtle top-center `"NOW"` tag
        draw_line(
            Point { x: now_x, y: plot.y },
            Point {
                x: now_x,
                y: plot.bottom(),
            },
            c.divider_w,
            c.sub_border,
            true,
        );
        let now_tag_font = ns_font(6.5, FONT_WEIGHT_BOLD, false);
        draw_text(
            "NOW",
            Rect::new(now_x - 16.0, chart_box.y + 1.5, 32.0, 9.0),
            now_tag_font,
            c.tertiary_label,
            TextAlign::Center,
        );

        // 3. Plot Data or Warmup Baseline Notice
        if series.past_actual.len() < 2 {
            let empty_font = ns_font(8.5, FONT_WEIGHT_MEDIUM, false);
            draw_text(
                "Collecting telemetry baseline...",
                Rect::new(plot.x, plot.y + (plot.h - 11.0) * 0.5, plot.w, 11.0),
                empty_font,
                c.tertiary_label,
                TextAlign::Center,
            );
        } else {
            let past_rect = Rect::new(plot.x, plot.y, now_x - plot.x, plot.h);
            let past_actual_pts = normalize_series(&series.past_actual, past_rect, range);

            // Extract contiguous `Some(v)` runs from `past_predicted` aligned to `past_actual`
            let n_past = series.past_actual.len();
            let denom = (n_past - 1) as f64;
            let pred_len = n_past.min(series.past_predicted.len());

            let mut pred_runs: Vec<(Vec<Point>, Vec<Point>)> = Vec::new();
            let mut cur_pred_run: Vec<Point> = Vec::new();
            let mut cur_act_run: Vec<Point> = Vec::new();
            for i in 0..pred_len {
                if let Some(pv) = series.past_predicted[i] {
                    if pv.is_finite() {
                        let px = past_rect.x + (i as f64 / denom) * past_rect.w;
                        let py = forecast_val_to_y(pv, plot, range);
                        cur_pred_run.push(Point { x: px, y: py });
                        cur_act_run.push(past_actual_pts[i]);
                        continue;
                    }
                }
                if !cur_pred_run.is_empty() {
                    pred_runs.push((
                        std::mem::take(&mut cur_act_run),
                        std::mem::take(&mut cur_pred_run),
                    ));
                }
            }
            if !cur_pred_run.is_empty() {
                pred_runs.push((cur_act_run, cur_pred_run));
            }

            // Subtle translucent error-gap fill between `past_actual` and `past_predicted`
            let err_fill =
                ThemeColors::with_alpha(past_pred_color, if c.grayscale { 0.11 } else { 0.13 });
            for (act_run, pred_run) in &pred_runs {
                if pred_run.len() >= 2 {
                    fill_band_polygon(act_run, pred_run, err_fill);
                }
            }

            // Left half: `past_actual` as crisp `LineStyle::Solid` area series
            draw_area_series_styled(
                &past_actual_pts,
                plot.bottom(),
                actual_color,
                1.55,
                if c.grayscale { 0.12 } else { 0.14 },
                0.01,
                LineStyle::Solid,
            );

            // Left half: `past_predicted` contiguous runs as `LineStyle::Dashed` overlay
            for (_, pred_run) in &pred_runs {
                if pred_run.len() >= 2 {
                    draw_line_series_styled(
                        pred_run,
                        past_pred_color,
                        if c.grayscale { 1.45 } else { 1.35 },
                        LineStyle::Dashed,
                    );
                } else if let Some(&pt) = pred_run.first() {
                    draw_circle_dot(pt.x, pt.y, 1.5, past_pred_color);
                }
            }

            // Right half (`NOW .. +5m`): confidence corridor + projected forecast trajectory
            let anchor_pt = *past_actual_pts.last().unwrap();
            let future_w = plot.right() - now_x;
            let n_fut = series.future_predicted.len();

            if n_fut > 0 && future_w > 1.0 {
                let x_for = |j: usize| -> f64 {
                    now_x + ((j + 1) as f64 / n_fut as f64) * future_w
                };

                // Translucent confidence corridor (`future_low .. future_high`), anchored at `NOW`
                let band_len = n_fut
                    .min(series.future_low.len())
                    .min(series.future_high.len());
                if band_len > 0 {
                    let mut hi_pts = Vec::with_capacity(band_len + 1);
                    let mut lo_pts = Vec::with_capacity(band_len + 1);
                    hi_pts.push(anchor_pt);
                    lo_pts.push(anchor_pt);
                    for j in 0..band_len {
                        let fx = x_for(j);
                        hi_pts.push(Point {
                            x: fx,
                            y: forecast_val_to_y(series.future_high[j], plot, range),
                        });
                        lo_pts.push(Point {
                            x: fx,
                            y: forecast_val_to_y(series.future_low[j], plot, range),
                        });
                    }
                    let band_alpha = if c.high_contrast { 0.20 } else { 0.15 };
                    fill_band_polygon(
                        &hi_pts,
                        &lo_pts,
                        ThemeColors::with_alpha(future_color, band_alpha),
                    );
                }

                // Projected forecast trajectory anchored smoothly at `(now_x, last_actual_y)`
                let mut fut_pts = Vec::with_capacity(n_fut + 1);
                fut_pts.push(anchor_pt);
                for (j, &fv) in series.future_predicted.iter().enumerate() {
                    fut_pts.push(Point {
                        x: x_for(j),
                        y: forecast_val_to_y(fv, plot, range),
                    });
                }
                draw_line_series_styled(&fut_pts, future_color, 1.55, LineStyle::DashDot);

                // Crisp endpoint marker at `+5m`
                if let Some(&end_pt) = fut_pts.last() {
                    draw_circle_dot(end_pt.x, end_pt.y, 2.0, future_color);
                }
            }

            // Crisp live anchor marker at `NOW`
            draw_circle_dot(anchor_pt.x, anchor_pt.y, 2.2, actual_color);
        }

        // 4. Bottom Micro X-Axis Labels (`-5m`, `NOW`, `+5m`)
        let xaxis_y = chart_box.bottom() + 1.0;
        draw_text(
            "-5m",
            Rect::new(plot.x, xaxis_y, 32.0, FORECAST_XAXIS_H - 1.0),
            axis_font,
            c.tertiary_label,
            TextAlign::Left,
        );
        draw_text(
            "NOW",
            Rect::new(now_x - 18.0, xaxis_y, 36.0, FORECAST_XAXIS_H - 1.0),
            axis_font,
            c.tertiary_label,
            TextAlign::Center,
        );
        draw_text(
            "+5m",
            Rect::new(plot.right() - 32.0, xaxis_y, 32.0, FORECAST_XAXIS_H - 1.0),
            axis_font,
            c.tertiary_label,
            TextAlign::Right,
        );
    }
}

// ============================================================================
// Card 8 — Live Apple Silicon SoC Die Floorplan & Anomaly Radar
// ============================================================================

#[allow(clippy::too_many_arguments)]
unsafe fn draw_die_core_bank(
    box_rect: Rect,
    title: &str,
    cores: &[&super::model::CoreSample],
    is_eff: bool,
    c: &ThemeColors,
) {
    unsafe {
        fill_and_stroke_rounded_rect(box_rect, 4.5, c.pill_bg, c.sub_border, 0.5);

        let hdr_font = ns_font(7.0, FONT_WEIGHT_BOLD, false);
        let avg_load = if cores.is_empty() {
            0.0
        } else {
            cores.iter().map(|cr| cr.load_pct.clamp(0.0, 100.0)).sum::<f32>() / cores.len() as f32
        };
        draw_text(
            title,
            Rect::new(box_rect.x + 4.0, box_rect.y + 1.5, box_rect.w * 0.6, 9.0),
            hdr_font,
            c.tertiary_label,
            TextAlign::Left,
        );
        draw_text(
            &format!("{:.0}%", avg_load.round()),
            Rect::new(
                box_rect.x + box_rect.w * 0.55,
                box_rect.y + 1.5,
                box_rect.w * 0.45 - 4.0,
                9.0,
            ),
            ns_font(7.0, FONT_WEIGHT_SEMIBOLD, true),
            c.secondary_label,
            TextAlign::Right,
        );

        if cores.is_empty() {
            return;
        }

        let gx = box_rect.x + 3.5;
        let gy = box_rect.y + 11.0;
        let gw = (box_rect.w - 7.0).max(10.0);
        let gh = (box_rect.h - 14.0).max(8.0);

        let n = cores.len();
        let rows = if n > 6 { 2 } else { 1 };
        let cols = n.div_ceil(rows);
        let gap_x = if cols > 6 { 1.8 } else { 2.5 };
        let gap_y = 2.0;
        let tile_w = ((gw - gap_x * (cols.saturating_sub(1) as f64)) / cols as f64).max(6.0);
        let tile_h = ((gh - gap_y * (rows.saturating_sub(1) as f64)) / rows as f64).max(6.0);

        let lbl_font = ns_font(if rows == 1 { 6.8 } else { 5.8 }, FONT_WEIGHT_BOLD, false);
        let val_font = ns_font(6.8, FONT_WEIGHT_SEMIBOLD, true);

        for (i, core) in cores.iter().enumerate() {
            let r = i / cols;
            let col = i % cols;
            let tx = gx + col as f64 * (tile_w + gap_x);
            let ty = gy + r as f64 * (tile_h + gap_y);
            let tile_rect = Rect::new(tx, ty, tile_w, tile_h);

            let load = core.load_pct.clamp(0.0, 100.0);
            let accent = if c.grayscale {
                if is_eff {
                    c.teal
                } else {
                    c.blue
                }
            } else if is_eff {
                if load >= 80.0 {
                    c.green
                } else {
                    c.teal
                }
            } else if load >= 85.0 {
                c.orange
            } else if load >= 60.0 {
                c.indigo
            } else {
                c.blue
            };

            let fill_alpha = 0.11 + (load as f64 / 100.0) * 0.36;
            let border_alpha = if c.high_contrast { 0.56 } else { 0.32 };
            fill_and_stroke_rounded_rect(
                tile_rect,
                3.0,
                ThemeColors::with_alpha(accent, fill_alpha),
                ThemeColors::with_alpha(accent, border_alpha),
                if c.high_contrast { 0.65 } else { 0.5 },
            );

            if rows == 1 && tile_h >= 20.0 {
                draw_text(
                    &core.label,
                    Rect::new(tx + 0.5, ty + 2.0, tile_w - 1.0, 9.0),
                    lbl_font,
                    c.label,
                    TextAlign::Center,
                );
                draw_text(
                    &format!("{:.0}%", load.round()),
                    Rect::new(tx + 0.5, ty + 11.5, tile_w - 1.0, 9.0),
                    val_font,
                    c.secondary_label,
                    TextAlign::Center,
                );
            } else {
                draw_text(
                    &core.label,
                    Rect::new(tx + 0.5, ty + (tile_h - 8.0) * 0.5, tile_w - 1.0, 8.0),
                    lbl_font,
                    c.label,
                    TextAlign::Center,
                );
            }
        }
    }
}

unsafe fn draw_silicon_die_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let pill_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "SILICON DIE LIVE",
            Rect::new(CONTENT_X, y + 0.5, 118.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let wl_label = if s.diagnostics.enabled && !s.diagnostics.workload_label.is_empty() {
            s.diagnostics.workload_label.as_str()
        } else {
            "Active"
        };
        let wl_col = match s.diagnostics.workload_level {
            0 => c.teal,
            1 => c.blue,
            2 => c.orange,
            _ => c.red,
        };
        let wl_w = draw_pill_badge_right(
            wl_label,
            wl.content_right,
            y - 0.75,
            15.5,
            pill_font,
            ThemeColors::with_alpha(wl_col, 0.14),
            c.accent_border(wl_col),
            c.pill_border_w,
            c.label,
            Some(wl_col),
        );

        let eff = s.diagnostics.efficiency_score;
        let eff_col = if eff >= 80 {
            c.green
        } else if eff >= 55 {
            c.amber
        } else {
            c.red
        };
        let eff_txt = format!("EFF {}", eff);
        let _ = draw_pill_badge_right(
            &eff_txt,
            wl.content_right - wl_w - 5.0,
            y - 0.75,
            15.5,
            pill_font,
            ThemeColors::with_alpha(eff_col, 0.14),
            c.accent_border(eff_col),
            c.pill_border_w,
            c.label,
            None,
        );

        y += SECTION_HEADER_H + 6.0;

        // 1. Etched Apple Silicon SoC Package Floorplan
        let pkg_rect = Rect::new(CONTENT_X, y, wl.content_w, DIE_PACKAGE_H);
        fill_and_stroke_rounded_rect(pkg_rect, 7.0, c.chart_bg, c.sub_border, c.sub_border_w);

        // Subtle package contact pins along left and right edges
        let pin_col = ThemeColors::with_alpha(c.label, if c.high_contrast { 0.24 } else { 0.14 });
        for i in 0..6 {
            let py = pkg_rect.y + 13.0 + i as f64 * 18.0;
            fill_rounded_rect(Rect::new(pkg_rect.x - 1.0, py, 2.2, 4.0), 0.8, pin_col);
            fill_rounded_rect(
                Rect::new(pkg_rect.right() - 1.2, py, 2.2, 4.0),
                0.8,
                pin_col,
            );
        }

        let die_x = pkg_rect.x + 5.0;
        let die_y = pkg_rect.y + 5.0;
        let die_w = pkg_rect.w - 10.0;
        let top_h = 80.0;
        let cpu_w = ((die_w - 4.5) * 0.56).floor();
        let right_x = die_x + cpu_w + 4.5;
        let right_w = die_w - cpu_w - 4.5;

        let p_cores: Vec<&super::model::CoreSample> =
            s.cores.iter().filter(|cr| !cr.is_efficiency()).collect();
        let e_cores: Vec<&super::model::CoreSample> =
            s.cores.iter().filter(|cr| cr.is_efficiency()).collect();

        if p_cores.is_empty() && e_cores.is_empty() {
            // x86_64 / fallback single CPU complex
            let cpu_rect = Rect::new(die_x, die_y, cpu_w, top_h);
            let cpu_fill_a = 0.10 + (s.cpu_load_pct.clamp(0.0, 100.0) as f64 / 100.0) * 0.26;
            fill_and_stroke_rounded_rect(
                cpu_rect,
                5.0,
                ThemeColors::with_alpha(c.blue, cpu_fill_a),
                c.accent_border(c.blue),
                c.sub_border_w,
            );
            draw_text(
                "CPU COMPLEX",
                Rect::new(cpu_rect.x + 6.0, cpu_rect.y + 5.0, cpu_w - 12.0, 10.0),
                ns_font(7.5, FONT_WEIGHT_BOLD, false),
                c.tertiary_label,
                TextAlign::Left,
            );
            draw_text(
                &format!("{:.0}%", s.cpu_load_pct.clamp(0.0, 100.0)),
                Rect::new(cpu_rect.x + 6.0, cpu_rect.y + 28.0, cpu_w - 12.0, 20.0),
                ns_font(16.0, FONT_WEIGHT_BOLD, true),
                c.label,
                TextAlign::Center,
            );
            let sub_t = s
                .cpu_temp_c
                .map(|t| s.temp_scale.format_temp(t))
                .unwrap_or_else(|| "Active".to_string());
            draw_text(
                &sub_t,
                Rect::new(cpu_rect.x + 6.0, cpu_rect.y + 54.0, cpu_w - 12.0, 12.0),
                ns_font(8.5, FONT_WEIGHT_MEDIUM, true),
                c.secondary_label,
                TextAlign::Center,
            );
        } else {
            let bank_h = 38.5;
            draw_die_core_bank(
                Rect::new(die_x, die_y, cpu_w, bank_h),
                "P-CORES",
                &p_cores,
                false,
                c,
            );
            draw_die_core_bank(
                Rect::new(die_x, die_y + bank_h + 3.0, cpu_w, bank_h),
                "E-CORES",
                &e_cores,
                true,
                c,
            );
        }

        // Right-top: GPU CORES silicon block
        let gpu_box = Rect::new(right_x, die_y, right_w, 48.0);
        let gpu_a = 0.09 + (s.gpu_load_pct.clamp(0.0, 100.0) as f64 / 100.0) * 0.25;
        fill_and_stroke_rounded_rect(
            gpu_box,
            4.5,
            ThemeColors::with_alpha(c.purple, gpu_a),
            c.accent_border(c.purple),
            c.sub_border_w,
        );
        // Subtle 4x2 shader-core grid texture on right edge of GPU block
        let cell_w = 5.5;
        let cell_h = 5.0;
        let tex_x0 = gpu_box.right() - 30.0;
        let tex_y0 = gpu_box.y + 7.0;
        let active_cells = ((s.gpu_load_pct.clamp(0.0, 100.0) / 100.0) * 8.0).round() as usize;
        for idx in 0..8 {
            let row = idx / 4;
            let col = idx % 4;
            let ca = if idx < active_cells { 0.45 } else { 0.14 };
            fill_rounded_rect(
                Rect::new(
                    tex_x0 + col as f64 * (cell_w + 1.5),
                    tex_y0 + row as f64 * (cell_h + 1.5),
                    cell_w,
                    cell_h,
                ),
                1.2,
                ThemeColors::with_alpha(c.purple, ca),
            );
        }
        draw_text(
            "GPU CORES",
            Rect::new(gpu_box.x + 5.0, gpu_box.y + 4.0, right_w - 38.0, 9.5),
            ns_font(7.0, FONT_WEIGHT_BOLD, false),
            c.tertiary_label,
            TextAlign::Left,
        );
        let gpu_main = if s.gpu_freq_mhz > 0 {
            format!(
                "{:.0}% @ {:.1}G",
                s.gpu_load_pct.clamp(0.0, 100.0),
                s.gpu_freq_mhz as f64 / 1000.0
            )
        } else {
            format!("{:.0}%", s.gpu_load_pct.clamp(0.0, 100.0))
        };
        draw_text(
            &gpu_main,
            Rect::new(gpu_box.x + 5.0, gpu_box.y + 18.0, right_w - 10.0, 13.0),
            ns_font(10.0, FONT_WEIGHT_BOLD, true),
            c.label,
            TextAlign::Left,
        );
        let gpu_sub = match s.gpu_temp_c {
            Some(gt) => format!("{:.1}W • {}", s.activity.gpu_power_w, s.temp_scale.format_temp(gt)),
            None => format!("{:.1}W", s.activity.gpu_power_w),
        };
        draw_text(
            &gpu_sub,
            Rect::new(gpu_box.x + 5.0, gpu_box.y + 33.5, right_w - 10.0, 10.0),
            ns_font(8.0, FONT_WEIGHT_MEDIUM, true),
            c.secondary_label,
            TextAlign::Left,
        );

        // Right-bottom: NEURAL ENGINE (ANE) silicon block
        let ane_box = Rect::new(right_x, die_y + 51.0, right_w, 29.0);
        let ane_active = s.activity.ane_power_w > 0.05;
        let ane_a = if ane_active { 0.22 } else { 0.08 };
        fill_and_stroke_rounded_rect(
            ane_box,
            4.5,
            ThemeColors::with_alpha(c.teal, ane_a),
            c.accent_border(c.teal),
            c.sub_border_w,
        );
        draw_text(
            "NEURAL ENGINE",
            Rect::new(ane_box.x + 5.0, ane_box.y + 3.0, right_w - 42.0, 9.5),
            ns_font(7.0, FONT_WEIGHT_BOLD, false),
            c.tertiary_label,
            TextAlign::Left,
        );
        draw_circle_dot(
            ane_box.right() - 32.0,
            ane_box.y + 7.5,
            2.0,
            if ane_active { c.teal } else { c.tertiary_label },
        );
        draw_text(
            if ane_active { "Active" } else { "Idle" },
            Rect::new(ane_box.right() - 28.0, ane_box.y + 3.0, 23.0, 9.5),
            ns_font(7.0, FONT_WEIGHT_SEMIBOLD, false),
            c.secondary_label,
            TextAlign::Left,
        );
        draw_text(
            &format!("ANE • {:.1}W", s.activity.ane_power_w),
            Rect::new(ane_box.x + 5.0, ane_box.y + 14.5, right_w - 10.0, 11.0),
            ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true),
            c.label,
            TextAlign::Left,
        );

        // Bottom strip: UNIFIED MEMORY FABRIC
        let mem_rect = Rect::new(die_x, die_y + 84.5, die_w, 27.5);
        fill_rounded_rect(mem_rect, 4.5, c.pill_bg);
        let ram_ratio = (s.memory.ram_pct.clamp(0.0, 100.0) as f64 / 100.0).clamp(0.0, 1.0);
        if ram_ratio > 0.01 {
            save_graphics_state();
            clip_rounded_rect(mem_rect, 4.5);
            fill_rounded_rect(
                Rect::new(mem_rect.x, mem_rect.y, mem_rect.w * ram_ratio, mem_rect.h),
                0.0,
                ThemeColors::with_alpha(c.blue, 0.16),
            );
            restore_graphics_state();
        }
        super::objc_helpers::stroke_rounded_rect(mem_rect, 4.5, c.sub_border_w, c.sub_border);

        draw_text(
            "UNIFIED MEMORY FABRIC",
            Rect::new(mem_rect.x + 5.0, mem_rect.y + 2.5, 130.0, 9.5),
            ns_font(7.0, FONT_WEIGHT_BOLD, false),
            c.tertiary_label,
            TextAlign::Left,
        );
        let pres_txt = match s.memory.pressure_pct {
            Some(p) => format!("{:.1}W • Pres {}%", s.activity.ram_power_w, p),
            None => format!("{:.1}W", s.activity.ram_power_w),
        };
        draw_text(
            &pres_txt,
            Rect::new(mem_rect.x + 135.0, mem_rect.y + 2.5, mem_rect.w - 140.0, 9.5),
            ns_font(7.5, FONT_WEIGHT_MEDIUM, true),
            c.secondary_label,
            TextAlign::Right,
        );

        let ram_main = format!(
            "{:.1} / {:.1} GB ({:.0}%)",
            s.memory.ram_used_gb,
            s.memory.ram_total_gb,
            s.memory.ram_pct.clamp(0.0, 100.0)
        );
        let vram_txt = s
            .memory
            .gpu_vram_in_use_gb
            .map(|v| format!("VRAM {:.1}G", v))
            .unwrap_or_default();
        draw_text(
            &ram_main,
            Rect::new(mem_rect.x + 5.0, mem_rect.y + 13.5, mem_rect.w * 0.65, 11.0),
            ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true),
            c.label,
            TextAlign::Left,
        );
        if !vram_txt.is_empty() {
            draw_text(
                &vram_txt,
                Rect::new(
                    mem_rect.x + mem_rect.w * 0.65,
                    mem_rect.y + 14.0,
                    mem_rect.w * 0.35 - 5.0,
                    10.5,
                ),
                ns_font(8.0, FONT_WEIGHT_MEDIUM, true),
                c.tertiary_label,
                TextAlign::Right,
            );
        }

        y += DIE_PACKAGE_H + 6.0;

        // 2. Thermal Headroom & Z-Score Anomaly Radar Strip
        let diag_rect = Rect::new(CONTENT_X, y, wl.content_w, DIE_DIAG_H);
        fill_and_stroke_rounded_rect(diag_rect, 5.0, c.chart_bg, c.sub_border, c.sub_border_w);

        let row1_y = diag_rect.y + 3.5;
        let headroom_str = match s.diagnostics.thermal_headroom_c {
            Some(h) => format!("Headroom {:.0}°", s.temp_scale.convert_delta(h).round()),
            None => "Headroom --".to_string(),
        };
        draw_text(
            &headroom_str,
            Rect::new(diag_rect.x + 6.0, row1_y, 84.0, 12.0),
            ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true),
            c.label,
            TextAlign::Left,
        );

        let (risk_txt, risk_col) = match s.diagnostics.throttle_risk {
            2 => ("Throttling", c.red),
            1 => ("Warm", c.amber),
            _ => ("Optimal", c.green),
        };
        let risk_w = 68.0;
        let risk_x = diag_rect.right() - risk_w - 6.0;
        draw_circle_dot(risk_x + 3.0, row1_y + 6.0, 2.3, risk_col);
        draw_text(
            risk_txt,
            Rect::new(risk_x + 8.0, row1_y + 0.5, risk_w - 8.0, 11.5),
            ns_font(8.0, FONT_WEIGHT_SEMIBOLD, false),
            c.secondary_label,
            TextAlign::Left,
        );

        let bar_x = diag_rect.x + 92.0;
        let bar_w = (risk_x - 6.0 - bar_x).max(20.0);
        let track = Rect::new(bar_x, row1_y + 3.5, bar_w, 5.0);
        fill_rounded_rect(track, 2.5, c.track_fill);
        let hr_ratio = s
            .diagnostics
            .thermal_headroom_c
            .map(|h| (h / 75.0).clamp(0.06, 1.0) as f64)
            .unwrap_or(0.5);
        fill_rounded_rect(
            Rect::new(track.x, track.y, (track.w * hr_ratio).max(4.0), track.h),
            2.5,
            risk_col,
        );
        if c.high_contrast {
            super::objc_helpers::stroke_rounded_rect(track, 2.5, 0.5, c.sub_border);
        }

        // Row 2: Z-Score Anomaly Radar readout
        let row2_y = diag_rect.y + 18.0;
        let alerts = s.diagnostics.active_anomalies;
        let alert_cnt_str = if alerts == 1 {
            "1 alert".to_string()
        } else {
            format!("{} alerts", alerts)
        };
        let cnt_w = 50.0;
        draw_text(
            &alert_cnt_str,
            Rect::new(diag_rect.right() - cnt_w - 6.0, row2_y, cnt_w, 12.0),
            ns_font(8.0, FONT_WEIGHT_MEDIUM, true),
            if alerts > 0 { c.label } else { c.tertiary_label },
            TextAlign::Right,
        );

        if let Some(ref anom) = s.diagnostics.latest_anomaly {
            let sev_col = match anom.severity {
                0 => c.blue,
                1 => c.orange,
                _ => c.red,
            };
            draw_circle_dot(diag_rect.x + 9.0, row2_y + 6.0, 2.3, sev_col);
            let txt = format!("{} • {}", anom.label, anom.detail);
            draw_text(
                &txt,
                Rect::new(diag_rect.x + 15.0, row2_y, diag_rect.w - cnt_w - 24.0, 12.0),
                ns_font(8.0, FONT_WEIGHT_MEDIUM, true),
                c.label,
                TextAlign::Left,
            );
        } else {
            draw_circle_dot(diag_rect.x + 9.0, row2_y + 6.0, 2.3, c.green);
            draw_text(
                "Radar Nominal • Z-score monitoring",
                Rect::new(diag_rect.x + 15.0, row2_y, diag_rect.w - cnt_w - 24.0, 12.0),
                ns_font(8.0, FONT_WEIGHT_REGULAR, false),
                c.secondary_label,
                TextAlign::Left,
            );
        }
    }
}

// ============================================================================
// Card 9 — Battery Vampire, Wakeups & Overnight Sleep Drain Tracker
// ============================================================================

unsafe fn draw_battery_vampire_card(
    s: &DashboardSnapshot,
    wl: CardWidthLayout,
    view_h: f64,
    c: &ThemeColors,
) {
    unsafe {
        draw_card_surface(wl, view_h, c);

        let mut y = CARD_OUTER_Y + CARD_PAD_Y;
        let header_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        let pill_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);

        draw_text(
            "BATTERY VAMPIRES",
            Rect::new(CONTENT_X, y + 0.5, 130.0, SECTION_HEADER_H),
            header_font,
            c.secondary_label,
            TextAlign::Left,
        );

        let (pwr_txt, pwr_col) = if s.activity.battery_percent.is_some() {
            let bd = s.activity.battery_details;
            let net = bd.and_then(|d| d.net_power_w);
            if s.activity.battery_charging {
                let label = match net {
                    Some(w) if w > 0.1 => format!("+{:.1}W Chg", w),
                    _ => "Charging".to_string(),
                };
                (label, c.green)
            } else if !s.activity.battery_plugged {
                let w_val = net
                    .map(|w| w.abs())
                    .filter(|&w| w > 0.1)
                    .unwrap_or_else(|| s.activity.sys_power_w.max(s.activity.soc_power_w));
                let rem = bd.and_then(|d| d.time_to_empty_mins).map(format_minutes_short);
                let label = match (w_val > 0.05, rem) {
                    (true, Some(r)) => format!("-{:.1}W • {}", w_val, r),
                    (true, None) => format!("-{:.1}W • Batt", w_val),
                    (false, Some(r)) => format!("Batt • {}", r),
                    (false, None) => "On Battery".to_string(),
                };
                (label, c.orange)
            } else {
                (format!("AC • {:.1}W", s.activity.soc_power_w), c.teal)
            }
        } else {
            (format!("AC • {:.1}W", s.activity.soc_power_w), c.teal)
        };

        let pwr_w = draw_pill_badge_right(
            &pwr_txt,
            wl.content_right,
            y - 0.75,
            15.5,
            pill_font,
            ThemeColors::with_alpha(pwr_col, 0.14),
            c.accent_border(pwr_col),
            c.pill_border_w,
            c.label,
            Some(pwr_col),
        );

        let total_wk = s.vampire.total_pkg_wakeups_per_sec;
        let (wk_txt, wk_col) = if !s.vampire.ready && s.vampire.top_vampires.is_empty() {
            ("Sampling…".to_string(), c.tertiary_label)
        } else {
            let col = if total_wk >= 250.0 {
                c.red
            } else if total_wk >= 100.0 {
                c.amber
            } else {
                c.blue
            };
            (format!("{} wk/s", total_wk.round().max(0.0) as u32), col)
        };
        let _ = draw_pill_badge_right(
            &wk_txt,
            wl.content_right - pwr_w - 5.0,
            y - 0.75,
            15.5,
            pill_font,
            ThemeColors::with_alpha(wk_col, 0.13),
            c.accent_border(wk_col),
            c.pill_border_w,
            c.label,
            None,
        );

        y += SECTION_HEADER_H + 6.0;

        // 1. Subheader columns
        let sub_font = ns_font(7.0, FONT_WEIGHT_BOLD, false);
        let imp_w = 40.0;
        let wk_w = 44.0;
        let est_w = 42.0;
        let est_x = wl.content_right - est_w;
        let wk_x = est_x - wk_w - 2.0;
        let imp_x = wk_x - imp_w - 2.0;
        let name_w = (imp_x - CONTENT_X - 4.0).max(90.0);

        draw_text(
            "PROCESS",
            Rect::new(CONTENT_X, y, name_w, VAMPIRE_SUBHEADER_H),
            sub_font,
            c.tertiary_label,
            TextAlign::Left,
        );
        draw_text(
            "IMPACT",
            Rect::new(imp_x, y, imp_w, VAMPIRE_SUBHEADER_H),
            sub_font,
            c.tertiary_label,
            TextAlign::Right,
        );
        draw_text(
            "WAKEUPS",
            Rect::new(wk_x, y, wk_w, VAMPIRE_SUBHEADER_H),
            sub_font,
            c.tertiary_label,
            TextAlign::Right,
        );
        draw_text(
            "EST PWR",
            Rect::new(est_x, y, est_w, VAMPIRE_SUBHEADER_H),
            sub_font,
            c.tertiary_label,
            TextAlign::Right,
        );

        y += VAMPIRE_SUBHEADER_H + 3.0;

        // 2. Top-5 Battery Vampires Rows
        let name_font = ns_font(8.8, FONT_WEIGHT_MEDIUM, false);
        let val_font = ns_font(8.3, FONT_WEIGHT_SEMIBOLD, true);
        let vamp_count = s.vampire.top_vampires.len().min(MAX_DISPLAYED_VAMPIRES);

        if vamp_count == 0 {
            let msg = if s.vampire.ready {
                "No significant background battery drainers"
            } else {
                "Measuring Energy Impact & package wakeups…"
            };
            draw_text(
                msg,
                Rect::new(CONTENT_X + 2.0, y + 2.0, wl.content_w - 4.0, VAMPIRE_ROW_H),
                name_font,
                c.tertiary_label,
                TextAlign::Left,
            );
            y += VAMPIRE_ROW_H;
        } else {
            let max_imp = s
                .vampire
                .top_vampires
                .iter()
                .take(vamp_count)
                .map(|v| v.energy_impact)
                .fold(35.0_f32, f32::max)
                .max(1.0);

            for (i, v) in s
                .vampire
                .top_vampires
                .iter()
                .take(vamp_count)
                .enumerate()
            {
                let ry = y + i as f64 * (VAMPIRE_ROW_H + VAMPIRE_ROW_GAP);
                let ratio = (v.energy_impact / max_imp).clamp(0.06, 1.0) as f64;
                let bar_col = match v.severity {
                    2 => c.red,
                    1 => c.orange,
                    _ => c.blue,
                };
                let bar_rect = Rect::new(CONTENT_X, ry, wl.content_w * ratio, VAMPIRE_ROW_H);
                if c.high_contrast {
                    fill_and_stroke_rounded_rect(
                        bar_rect,
                        3.5,
                        ThemeColors::with_alpha(bar_col, 0.16),
                        ThemeColors::with_alpha(bar_col, 0.42),
                        0.6,
                    );
                } else {
                    fill_rounded_rect(
                        bar_rect,
                        3.5,
                        ThemeColors::with_alpha(bar_col, 0.15),
                    );
                }

                draw_circle_dot(CONTENT_X + 6.5, ry + VAMPIRE_ROW_H * 0.5, 2.2, bar_col);
                let display_name = if v.preventing_sleep {
                    format!("{} [Sleep]", v.name)
                } else {
                    v.name.clone()
                };
                draw_text(
                    &display_name,
                    Rect::new(CONTENT_X + 12.0, ry + 2.2, (name_w - 12.0).max(60.0), 12.0),
                    name_font,
                    c.label,
                    TextAlign::Left,
                );
                draw_text(
                    &format!("{:.1}", v.energy_impact.max(0.0)),
                    Rect::new(imp_x, ry + 2.2, imp_w, 12.0),
                    val_font,
                    c.secondary_label,
                    TextAlign::Right,
                );
                draw_text(
                    &format_wakeups_compact(v.pkg_wakeups_per_sec),
                    Rect::new(wk_x, ry + 2.2, wk_w, 12.0),
                    val_font,
                    c.secondary_label,
                    TextAlign::Right,
                );
                draw_text(
                    &format_watts_compact(v.est_watts),
                    Rect::new(est_x, ry + 2.2, est_w - 3.0, 12.0),
                    val_font,
                    c.label,
                    TextAlign::Right,
                );
            }
            let rows_h = vamp_count as f64 * VAMPIRE_ROW_H
                + (vamp_count.saturating_sub(1) as f64) * VAMPIRE_ROW_GAP;
            y += rows_h;
        }

        y += 6.0;

        // 3. Sleep Blockers & Overnight Sleep Drain Strip
        let sleep_rect = Rect::new(CONTENT_X, y, wl.content_w, VAMPIRE_SLEEP_H);
        fill_and_stroke_rounded_rect(sleep_rect, 5.0, c.chart_bg, c.sub_border, c.sub_border_w);

        let row1_y = sleep_rect.y + 4.0;
        let blk_cnt = s.vampire.sleep_blockers.len();
        let blk_cnt_str = if blk_cnt == 1 {
            "1 blocker".to_string()
        } else {
            format!("{} blockers", blk_cnt)
        };
        let blk_cnt_w = 58.0;
        draw_text(
            &blk_cnt_str,
            Rect::new(sleep_rect.right() - blk_cnt_w - 6.0, row1_y, blk_cnt_w, 12.0),
            ns_font(7.8, FONT_WEIGHT_SEMIBOLD, true),
            if blk_cnt > 0 { c.label } else { c.tertiary_label },
            TextAlign::Right,
        );

        if blk_cnt > 0 {
            let names: Vec<String> = s
                .vampire
                .sleep_blockers
                .iter()
                .take(2)
                .map(|b| format!("{} ({})", b.name, b.scope))
                .collect();
            let extra = if blk_cnt > 2 {
                format!(" +{}", blk_cnt - 2)
            } else {
                String::new()
            };
            let dot_col = if s.vampire.sleep_blockers.iter().any(|b| b.scope.contains("Display")) {
                c.red
            } else {
                c.orange
            };
            draw_circle_dot(sleep_rect.x + 9.0, row1_y + 6.0, 2.2, dot_col);
            draw_text(
                &format!("Blocking: {}{}", names.join(", "), extra),
                Rect::new(
                    sleep_rect.x + 15.0,
                    row1_y,
                    sleep_rect.w - blk_cnt_w - 24.0,
                    12.0,
                ),
                ns_font(8.0, FONT_WEIGHT_MEDIUM, true),
                c.label,
                TextAlign::Left,
            );
        } else {
            draw_circle_dot(sleep_rect.x + 9.0, row1_y + 6.0, 2.2, c.green);
            draw_text(
                "Sleep Allowed • No display/system assertions",
                Rect::new(
                    sleep_rect.x + 15.0,
                    row1_y,
                    sleep_rect.w - blk_cnt_w - 24.0,
                    12.0,
                ),
                ns_font(8.0, FONT_WEIGHT_REGULAR, false),
                c.secondary_label,
                TextAlign::Left,
            );
        }

        // Row 2: Overnight Sleep Drain & DarkWakes
        let row2_y = sleep_rect.y + 19.5;
        let dw_w = 78.0;
        let dw_txt = match (s.vampire.dark_wake_count, s.vampire.sleep_count) {
            (Some(dw), Some(sc)) => match s.vampire.last_sleep.as_ref().and_then(|ls| ls.dark_wakes_delta) {
                Some(d) if d > 0 => format!("+{} DW ({} tot)", d, dw),
                _ => format!("DW {} • S {}", dw, sc),
            },
            _ => "No wake stats".to_string(),
        };
        draw_text(
            &dw_txt,
            Rect::new(sleep_rect.right() - dw_w - 6.0, row2_y, dw_w, 12.0),
            ns_font(7.8, FONT_WEIGHT_MEDIUM, true),
            c.secondary_label,
            TextAlign::Right,
        );

        if let Some(ref ls) = s.vampire.last_sleep {
            let dur = format_sleep_duration_compact(ls.duration_secs);
            let sleep_str = match (ls.drain_pct, ls.drain_pct_per_hr) {
                (Some(dp), Some(rate)) => {
                    format!("Sleep {} • -{}% ({:.1}%/h) • {}", dur, dp, rate, ls.wake_reason)
                }
                (Some(dp), None) => format!("Sleep {} • -{}% • {}", dur, dp, ls.wake_reason),
                _ => format!("Last Sleep {} • {}", dur, ls.wake_reason),
            };
            let dot_col = if ls.high_sleep_drain { c.orange } else { c.teal };
            draw_circle_dot(sleep_rect.x + 9.0, row2_y + 6.0, 2.2, dot_col);
            draw_text(
                &sleep_str,
                Rect::new(
                    sleep_rect.x + 15.0,
                    row2_y,
                    sleep_rect.w - dw_w - 24.0,
                    12.0,
                ),
                ns_font(8.0, FONT_WEIGHT_MEDIUM, true),
                c.label,
                TextAlign::Left,
            );
        } else {
            draw_circle_dot(sleep_rect.x + 9.0, row2_y + 6.0, 2.2, c.teal);
            draw_text(
                "Sleep Drain Tracker • Ready for next sleep cycle",
                Rect::new(
                    sleep_rect.x + 15.0,
                    row2_y,
                    sleep_rect.w - dw_w - 24.0,
                    12.0,
                ),
                ns_font(8.0, FONT_WEIGHT_REGULAR, false),
                c.secondary_label,
                TextAlign::Left,
            );
        }
    }
}
