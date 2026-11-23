//! Custom native Retina `NSView` subclass (`MacMonCardView`) and rendering
//! implementations for all 5 MacMon v2.0.0 graphical dashboard cards.

#![allow(unexpected_cfgs)]

use super::layout::{
    card_height, compute_core_bar_layout, compute_memory_segments, compute_power_range,
    compute_rate_range, compute_temp_range, normalize_series, pressure_level, thermal_fill_ratio,
    thermal_level, ChartRange, Point, PressureLevel, Rect, ThermalLevel, ACTIVITY_BAT_HEALTH_H,
    ACTIVITY_HW_ROW_H, ACTIVITY_IO_GAP, ACTIVITY_IO_ROW_H, ACTIVITY_POWER_SPARK_H,
    ACTIVITY_RAILS_H, CARD_OUTER_X, CARD_OUTER_Y, CARD_PAD_X, CARD_PAD_Y, CARD_WIDTH, CONTENT_X,
    CPU_CHART_BOX_H, CPU_FALLBACK_BAR_H, CPU_PER_CORE_HEADER_H, LEGEND_ROW_H,
    MAX_DISPLAYED_PROCESSES, MAX_DISPLAYED_SENSORS, MEM_BAR_H, MEM_CHART_BOX_H, MEM_LEGEND_H,
    MEM_SWAP_ROW_H, PROCESS_ROW_GAP, PROCESS_ROW_H, PROCESS_SUBHEADER_H, SECTION_HEADER_H,
    SENSOR_FALLBACK_H, SENSOR_ROW_GAP, SENSOR_ROW_H, THERMAL_CHART_BOX_H,
};
use super::model::{
    format_mem_short, format_minutes_short, format_rate_compact, format_swap_mb, format_uptime,
    CardKind, DashboardSnapshot, ThemeStyle,
};
use super::objc_helpers::{
    clip_rounded_rect, draw_area_series, draw_area_series_styled, draw_circle_dot, draw_line,
    draw_line_series, draw_line_series_styled, draw_line_swatch, draw_pill_badge_right, draw_text,
    fill_and_stroke_rounded_rect, fill_rounded_rect, measure_text_width, ns_font,
    restore_graphics_state, save_graphics_state, set_view_needs_display, with_autorelease_pool, Id,
    LineStyle, NSRect, NSSize, TextAlign, ThemeColors, FONT_WEIGHT_BOLD, FONT_WEIGHT_MEDIUM,
    FONT_WEIGHT_REGULAR, FONT_WEIGHT_SEMIBOLD,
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
