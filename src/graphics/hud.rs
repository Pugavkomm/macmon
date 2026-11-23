//! Floating translucent HUD overlay (`NSPanel` + `NSVisualEffectView` vibrancy)
//! for monitoring live CPU/GPU/VRAM/SoC Watts/Temp while working in other apps.
//!
//! Uses `NSWindowStyleMaskNonactivatingPanel` (`128`) and `orderFrontRegardless`
//! so it stays visible above normal windows without stealing keyboard focus.

#![allow(unexpected_cfgs)]

use super::layout::{compute_auto_range, normalize_series, ChartRange, Point, Rect};
use super::model::{format_mem_short, CardKind, DashboardSnapshot, ThemeStyle};
use super::objc_helpers::{
    draw_area_series, draw_area_series_styled, draw_circle_dot, draw_line, draw_line_series,
    draw_line_series_styled, draw_line_swatch, draw_pill_badge_right, draw_text,
    fill_and_stroke_rounded_rect, fill_rounded_rect, ns_font, ns_string_auto,
    set_view_needs_display, with_autorelease_pool, Id, LineStyle, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSPoint, NSRect, NSSize, TextAlign, ThemeColors, FONT_WEIGHT_BOLD,
    FONT_WEIGHT_MEDIUM, FONT_WEIGHT_REGULAR, FONT_WEIGHT_SEMIBOLD, NIL,
};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};

pub const HUD_WIDTH: f64 = 292.0;
pub const HUD_HEIGHT: f64 = 92.0;
pub const HUD_CORNER_RADIUS: f64 = 12.0;

const HUD_VIEW_CLASS: &str = "MacMonHudView";
const HUD_DELEGATE_CLASS: &str = "MacMonHudDelegate";
const IVAR_HUD_STATE: &str = "_macmonHudState";
const IVAR_HUD_CLOSE_CB: &str = "_macmonHudCloseCb";
const IVAR_HUD_MOVE_CB: &str = "_macmonHudMoveCb";

const NS_WINDOW_STYLE_NONACTIVATING_PANEL: usize = 1 << 7; // 128
const NS_BACKING_STORE_BUFFERED: usize = 2;
const NS_FLOATING_WINDOW_LEVEL: isize = 3;
const NS_COLLECTION_BEHAVIOR_HUD: usize = (1 << 0) | (1 << 4) | (1 << 8); // CanJoinAllSpaces | Stationary | FullScreenAuxiliary
const NS_VIEW_WIDTH_HEIGHT_SIZABLE: usize = (1 << 1) | (1 << 4); // 18
const NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW: isize = 0;
const NS_VISUAL_EFFECT_MATERIAL_POPOVER: isize = 6;
const NS_VISUAL_EFFECT_STATE_ACTIVE: isize = 1;
const NS_BITMAP_IMAGE_FILE_TYPE_PNG: usize = 4;

static REGISTER_HUD_CLASSES: Once = Once::new();
static SUPPRESS_MOVE_CALLBACK: AtomicBool = AtomicBool::new(false);

type SharedSnapshot = Arc<Mutex<DashboardSnapshot>>;
pub type HudCloseCallback = fn();
pub type HudMoveCallback = fn(i32, i32);

fn ensure_hud_classes() -> (&'static Class, &'static Class) {
    REGISTER_HUD_CLASSES.call_once(|| {
        let view_super = Class::get("NSView").expect("NSView");
        let mut vdecl = ClassDecl::new(HUD_VIEW_CLASS, view_super).expect("register MacMonHudView");
        vdecl.add_ivar::<*mut c_void>(IVAR_HUD_STATE);
        vdecl.add_ivar::<usize>(IVAR_HUD_CLOSE_CB);
        unsafe {
            vdecl.add_method(
                sel!(isFlipped),
                hud_view_is_flipped as extern "C" fn(&Object, Sel) -> BOOL,
            );
            vdecl.add_method(
                sel!(acceptsFirstMouse:),
                hud_view_accepts_first_mouse as extern "C" fn(&Object, Sel, Id) -> BOOL,
            );
            vdecl.add_method(
                sel!(drawRect:),
                hud_view_draw_rect as extern "C" fn(&Object, Sel, NSRect),
            );
            vdecl.add_method(
                sel!(mouseDown:),
                hud_view_mouse_down as extern "C" fn(&Object, Sel, Id),
            );
            vdecl.add_method(
                sel!(dealloc),
                hud_view_dealloc as extern "C" fn(&mut Object, Sel),
            );
        }
        vdecl.register();

        let obj_super = Class::get("NSObject").expect("NSObject");
        let mut ddecl =
            ClassDecl::new(HUD_DELEGATE_CLASS, obj_super).expect("register MacMonHudDelegate");
        ddecl.add_ivar::<usize>(IVAR_HUD_MOVE_CB);
        unsafe {
            ddecl.add_method(
                sel!(windowDidMove:),
                hud_delegate_window_did_move as extern "C" fn(&Object, Sel, Id),
            );
        }
        ddecl.register();
    });

    (
        Class::get(HUD_VIEW_CLASS).expect("MacMonHudView"),
        Class::get(HUD_DELEGATE_CLASS).expect("MacMonHudDelegate"),
    )
}

extern "C" fn hud_view_is_flipped(_this: &Object, _cmd: Sel) -> BOOL {
    YES
}

extern "C" fn hud_view_accepts_first_mouse(_this: &Object, _cmd: Sel, _event: Id) -> BOOL {
    YES
}

extern "C" fn hud_view_dealloc(this: &mut Object, _cmd: Sel) {
    unsafe {
        let ptr: *mut c_void = *this.get_ivar(IVAR_HUD_STATE);
        if !ptr.is_null() {
            let _ = Box::from_raw(ptr as *mut SharedSnapshot);
            this.set_ivar(IVAR_HUD_STATE, std::ptr::null_mut::<c_void>());
        }
        let superclass = Class::get("NSView").expect("NSView");
        let _: () = msg_send![super(this, superclass), dealloc];
    }
}

extern "C" fn hud_view_mouse_down(this: &Object, _cmd: Sel, event: Id) {
    with_autorelease_pool(|| unsafe {
        let win_pt: NSPoint = msg_send![event, locationInWindow];
        let local: NSPoint = msg_send![this, convertPoint:win_pt fromView:NIL];
        let bounds: NSRect = msg_send![this, bounds];

        // Hit-test compact top-right `×` close pill (`x >= w - 24`, `y <= 22`)
        if local.x >= bounds.size.width - 24.0 && local.y <= 22.0 {
            let cb_addr: usize = *this.get_ivar(IVAR_HUD_CLOSE_CB);
            if cb_addr != 0 {
                let cb: HudCloseCallback = std::mem::transmute(cb_addr);
                cb();
                return;
            }
        }

        let superclass = Class::get("NSView").expect("NSView");
        let _: () = msg_send![super(this, superclass), mouseDown: event];
    });
}

extern "C" fn hud_view_draw_rect(this: &Object, _cmd: Sel, _dirty: NSRect) {
    with_autorelease_pool(|| unsafe {
        let state_ptr: *mut c_void = *this.get_ivar(IVAR_HUD_STATE);
        if state_ptr.is_null() {
            return;
        }
        let shared = &*(state_ptr as *const SharedSnapshot);
        let snapshot = match shared.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let bounds: NSRect = msg_send![this, bounds];
        let colors = ThemeColors::for_options(
            snapshot.high_contrast_borders,
            snapshot.theme_style == ThemeStyle::Grayscale,
        );
        draw_hud(&snapshot, bounds.size.width.max(HUD_WIDTH), bounds.size.height.max(HUD_HEIGHT), &colors);
    });
}

extern "C" fn hud_delegate_window_did_move(this: &Object, _cmd: Sel, notification: Id) {
    if SUPPRESS_MOVE_CALLBACK.load(Ordering::SeqCst) {
        return;
    }
    with_autorelease_pool(|| unsafe {
        let cb_addr: usize = *this.get_ivar(IVAR_HUD_MOVE_CB);
        if cb_addr == 0 || notification.is_null() {
            return;
        }
        let win: Id = msg_send![notification, object];
        if win.is_null() {
            return;
        }
        let is_visible: BOOL = msg_send![win, isVisible];
        if is_visible == NO {
            return;
        }
        let frame: NSRect = msg_send![win, frame];
        let cb: HudMoveCallback = std::mem::transmute(cb_addr);
        cb(frame.origin.x.round() as i32, frame.origin.y.round() as i32);
    });
}

/// Validates saved `(x, y)` coordinates against connected screen visible frames,
/// falling back to the top-right corner of `mainScreen` below the menu bar.
pub(crate) fn resolve_hud_origin(saved: (Option<i32>, Option<i32>)) -> NSPoint {
    unsafe {
        let screen_cls = match Class::get("NSScreen") {
            Some(c) => c,
            None => return NSPoint { x: 100.0, y: 100.0 },
        };

        if let (Some(sx), Some(sy)) = saved {
            let candidate = Rect::new(sx as f64, sy as f64, HUD_WIDTH, HUD_HEIGHT);
            let screens: Id = msg_send![screen_cls, screens];
            if !screens.is_null() {
                let count: usize = msg_send![screens, count];
                for i in 0..count {
                    let scr: Id = msg_send![screens, objectAtIndex: i];
                    let vf: NSRect = msg_send![scr, visibleFrame];
                    let ix_left = candidate.x.max(vf.origin.x);
                    let ix_right = (candidate.x + candidate.w).min(vf.origin.x + vf.size.width);
                    let ix_bottom = candidate.y.max(vf.origin.y);
                    let ix_top = (candidate.y + candidate.h).min(vf.origin.y + vf.size.height);
                    if (ix_right - ix_left) >= 48.0 && (ix_top - ix_bottom) >= 36.0 {
                        return NSPoint {
                            x: candidate.x,
                            y: candidate.y,
                        };
                    }
                }
            }
        }

        let main_scr: Id = msg_send![screen_cls, mainScreen];
        if !main_scr.is_null() {
            let vf: NSRect = msg_send![main_scr, visibleFrame];
            return NSPoint {
                x: vf.origin.x + vf.size.width - HUD_WIDTH - 16.0,
                y: vf.origin.y + vf.size.height - HUD_HEIGHT - 12.0,
            };
        }

        NSPoint { x: 120.0, y: 600.0 }
    }
}

/// Non-activating translucent `NSPanel` floating HUD overlay with `NSVisualEffectView` vibrancy.
pub struct FloatingHud {
    panel: Id,
    hud_view: Id,
    delegate: Id,
}

unsafe impl Send for FloatingHud {}
unsafe impl Sync for FloatingHud {}

impl Drop for FloatingHud {
    fn drop(&mut self) {
        with_autorelease_pool(|| unsafe {
            if !self.panel.is_null() {
                let _: () = msg_send![self.panel, setDelegate: NIL];
                let _: () = msg_send![self.panel, orderOut: NIL];
                let _: () = msg_send![self.panel, release];
                self.panel = NIL;
            }
            if !self.delegate.is_null() {
                let _: () = msg_send![self.delegate, release];
                self.delegate = NIL;
            }
        });
    }
}

/// Builds the `NSVisualEffectView` + `MacMonHudView` vibrancy hierarchy (safe on any thread).
pub(crate) unsafe fn create_hud_content_hierarchy(
    shared_snapshot: SharedSnapshot,
    on_close: HudCloseCallback,
) -> (Id, Id) {
    unsafe {
        let (view_cls, _) = ensure_hud_classes();
        let vef_cls = Class::get("NSVisualEffectView").expect("NSVisualEffectView");

        let vef: Id = msg_send![vef_cls, alloc];
        let vef: Id = msg_send![vef, initWithFrame: NSRect::new(0.0, 0.0, HUD_WIDTH, HUD_HEIGHT)];
        let vef: Id = msg_send![vef, autorelease];
        let _: () = msg_send![vef, setBlendingMode: NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW];
        let _: () = msg_send![vef, setMaterial: NS_VISUAL_EFFECT_MATERIAL_POPOVER];
        let _: () = msg_send![vef, setState: NS_VISUAL_EFFECT_STATE_ACTIVE];
        let _: () = msg_send![vef, setAutoresizingMask: NS_VIEW_WIDTH_HEIGHT_SIZABLE];
        let _: () = msg_send![vef, setWantsLayer: YES as BOOL];
        let layer: Id = msg_send![vef, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setCornerRadius: HUD_CORNER_RADIUS];
            let _: () = msg_send![layer, setMasksToBounds: YES as BOOL];
        }

        let hud_view: Id = msg_send![view_cls, alloc];
        let hud_view: Id = msg_send![hud_view, initWithFrame: NSRect::new(0.0, 0.0, HUD_WIDTH, HUD_HEIGHT)];
        let hud_view: Id = msg_send![hud_view, autorelease];
        let _: () = msg_send![hud_view, setAutoresizingMask: NS_VIEW_WIDTH_HEIGHT_SIZABLE];
        {
            let obj = &mut *hud_view;
            let boxed = Box::into_raw(Box::new(shared_snapshot)) as *mut c_void;
            obj.set_ivar(IVAR_HUD_STATE, boxed);
            obj.set_ivar(IVAR_HUD_CLOSE_CB, on_close as usize);
        }
        let _: () = msg_send![vef, addSubview: hud_view];
        (vef, hud_view)
    }
}

impl FloatingHud {
    pub fn new(
        shared_snapshot: SharedSnapshot,
        on_close: HudCloseCallback,
        on_move: HudMoveCallback,
    ) -> Self {
        with_autorelease_pool(|| unsafe {
            let (_, delegate_cls) = ensure_hud_classes();

            let panel_cls = Class::get("NSPanel").expect("NSPanel");
            let color_cls = Class::get("NSColor").expect("NSColor");

            let panel: Id = msg_send![panel_cls, alloc];
            let panel: Id = msg_send![
                panel,
                initWithContentRect: NSRect::new(0.0, 0.0, HUD_WIDTH, HUD_HEIGHT)
                styleMask: NS_WINDOW_STYLE_NONACTIVATING_PANEL
                backing: NS_BACKING_STORE_BUFFERED
                defer: NO as BOOL
            ];
            let _: () = msg_send![panel, setLevel: NS_FLOATING_WINDOW_LEVEL];
            let _: () = msg_send![panel, setCollectionBehavior: NS_COLLECTION_BEHAVIOR_HUD];
            let _: () = msg_send![panel, setHidesOnDeactivate: NO as BOOL];
            let _: () = msg_send![panel, setFloatingPanel: YES as BOOL];
            let _: () = msg_send![panel, setOpaque: NO as BOOL];
            let clear: Id = msg_send![color_cls, clearColor];
            let _: () = msg_send![panel, setBackgroundColor: clear];
            let _: () = msg_send![panel, setHasShadow: YES as BOOL];
            let _: () = msg_send![panel, setMovableByWindowBackground: YES as BOOL];
            let _: () = msg_send![panel, setReleasedWhenClosed: NO as BOOL];

            // Vibrancy backdrop (`NSVisualEffectView`) adapting automatically to Dark & Light Mode
            let (vef, hud_view) = create_hud_content_hierarchy(shared_snapshot, on_close);
            let _: () = msg_send![panel, setContentView: vef];

            // Window move delegate
            let delegate: Id = msg_send![delegate_cls, alloc];
            let delegate: Id = msg_send![delegate, init];
            {
                let dobj = &mut *delegate;
                dobj.set_ivar(IVAR_HUD_MOVE_CB, on_move as usize);
            }
            let _: () = msg_send![panel, setDelegate: delegate];

            Self {
                panel,
                hud_view,
                delegate,
            }
        })
    }

    pub fn show(&mut self, saved_pos: (Option<i32>, Option<i32>)) {
        with_autorelease_pool(|| unsafe {
            if self.panel.is_null() {
                return;
            }
            SUPPRESS_MOVE_CALLBACK.store(true, Ordering::SeqCst);
            let origin = resolve_hud_origin(saved_pos);
            let _: () = msg_send![self.panel, setFrameOrigin: origin];
            SUPPRESS_MOVE_CALLBACK.store(false, Ordering::SeqCst);

            let _: () = msg_send![self.panel, orderFrontRegardless];
            self.invalidate();
        });
    }

    pub fn hide(&mut self) {
        with_autorelease_pool(|| unsafe {
            if !self.panel.is_null() {
                let _: () = msg_send![self.panel, orderOut: NIL];
            }
        });
    }

    pub fn invalidate(&self) {
        unsafe {
            set_view_needs_display(self.hud_view);
        }
    }

    pub fn is_visible(&self) -> bool {
        if self.panel.is_null() {
            return false;
        }
        unsafe {
            let v: BOOL = msg_send![self.panel, isVisible];
            v != NO
        }
    }
}

/// Renders the compact translucent HUD content (top bar + 4 metric tiles + live mini sparkline).
pub(crate) unsafe fn draw_hud(s: &DashboardSnapshot, w: f64, h: f64, c: &ThemeColors) {
    unsafe {
        // Subtle rounded hairline border around HUD panel
        let outer = Rect::new(0.5, 0.5, (w - 1.0).max(40.0), (h - 1.0).max(40.0));
        super::objc_helpers::stroke_rounded_rect(
            outer,
            HUD_CORNER_RADIUS - 0.5,
            c.hud_border_w,
            c.hud_border,
        );

        let pad_x = 10.0;
        let inner_w = w - pad_x * 2.0;

        // 1. Top Header Bar: ` Apple M4` | temp + SoC W pill + `×` button
        let close_w = 14.0;
        let close_x = w - pad_x - close_w;
        let close_rect = Rect::new(close_x, 6.5, close_w, 14.0);
        if c.high_contrast {
            fill_and_stroke_rounded_rect(
                close_rect,
                4.0,
                ThemeColors::with_alpha(c.label, 0.08),
                c.sub_border,
                0.6,
            );
        } else {
            fill_rounded_rect(
                close_rect,
                4.0,
                ThemeColors::with_alpha(c.label, 0.08),
            );
        }
        let close_font = ns_font(9.5, FONT_WEIGHT_BOLD, false);
        draw_text(
            "×",
            Rect::new(close_x, 5.5, close_w, 14.0),
            close_font,
            c.secondary_label,
            TextAlign::Center,
        );

        let pill_font = ns_font(8.5, FONT_WEIGHT_SEMIBOLD, true);
        let soc_text = format!("{:.1}W", s.activity.soc_power_w);
        let soc_w = draw_pill_badge_right(
            &soc_text,
            close_x - 5.0,
            6.5,
            14.5,
            pill_font,
            ThemeColors::with_alpha(c.orange, 0.15),
            c.accent_border(c.orange),
            c.pill_border_w,
            c.label,
            Some(c.orange),
        );

        let temp_right = close_x - 5.0 - soc_w - 5.0;
        let temp_str = match s.cpu_temp_c {
            Some(t) => s.temp_scale.format_temp(t),
            None => format!("--{}", s.temp_scale.symbol()),
        };
        let temp_col = match s.cpu_temp_c {
            Some(t) if t >= 85.0 => c.red,
            Some(t) if t >= 70.0 => c.orange,
            _ => c.teal,
        };
        let temp_w = draw_pill_badge_right(
            &temp_str,
            temp_right,
            6.5,
            14.5,
            pill_font,
            ThemeColors::with_alpha(temp_col, 0.14),
            c.accent_border(temp_col),
            c.pill_border_w,
            c.label,
            Some(temp_col),
        );

        let left_w = (temp_right - temp_w - pad_x - 6.0).max(60.0);
        let title_font = ns_font(10.5, FONT_WEIGHT_BOLD, false);
        let chip_short = s.chip_name.replace("Apple ", "");
        let title = format!("\u{F8FF} {}", chip_short);
        draw_text(
            &title,
            Rect::new(pad_x, 7.0, left_w, 14.0),
            title_font,
            c.label,
            TextAlign::Left,
        );

        // 2. Four Compact Metric Tiles (`CPU`, `GPU`, `RAM`, `VRAM` or `BAT`)
        let tiles_y = 25.5;
        let tiles_h = 33.0;
        let tile_gap = 5.0;
        let tile_w = (inner_w - tile_gap * 3.0) / 4.0;

        let fourth_label;
        let fourth_val;
        let fourth_sub;
        let fourth_accent;
        if let Some(vram) = s.memory.gpu_vram_in_use_gb {
            fourth_label = "VRAM";
            fourth_val = format!("{:.1}G", vram);
            fourth_sub = s
                .memory
                .gpu_vram_alloc_gb
                .map(|a| format!("/{:.1}G", a))
                .unwrap_or_else(|| "Used".into());
            fourth_accent = c.indigo;
        } else if let Some(bat) = s.activity.battery_percent {
            fourth_label = "BAT";
            fourth_val = format!("{}%", bat);
            fourth_sub = if s.activity.battery_charging {
                "Chg".into()
            } else if s.activity.battery_plugged {
                "AC".into()
            } else {
                "Batt".into()
            };
            fourth_accent = c.green;
        } else {
            fourth_label = "SYS";
            fourth_val = format!("{:.1}W", s.activity.sys_power_w);
            fourth_sub = "Total".into();
            fourth_accent = c.green;
        }

        let gpu_sub = if s.gpu_freq_mhz > 0 {
            format!("{:.1}G", s.gpu_freq_mhz as f64 / 1000.0)
        } else {
            "GPU".into()
        };

        let tiles = [
            (
                "CPU",
                format!("{:.0}%", s.cpu_load_pct.clamp(0.0, 100.0).round()),
                if !s.cores.is_empty() {
                    format!("{}c", s.cores.len())
                } else {
                    "Load".into()
                },
                c.blue,
                (s.cpu_load_pct / 100.0).clamp(0.0, 1.0) as f64,
            ),
            (
                "GPU",
                format!("{:.0}%", s.gpu_load_pct.clamp(0.0, 100.0).round()),
                gpu_sub,
                c.purple,
                (s.gpu_load_pct / 100.0).clamp(0.0, 1.0) as f64,
            ),
            (
                "RAM",
                format!("{:.1}G", s.memory.ram_used_gb),
                format!("{:.0}%", s.memory.ram_pct.clamp(0.0, 100.0).round()),
                c.teal,
                (s.memory.ram_pct / 100.0).clamp(0.0, 1.0) as f64,
            ),
            (fourth_label, fourth_val, fourth_sub, fourth_accent, 0.0),
        ];

        let lbl_font = ns_font(7.5, FONT_WEIGHT_BOLD, false);
        let val_font = ns_font(10.5, FONT_WEIGHT_BOLD, true);
        let sub_font = ns_font(7.5, FONT_WEIGHT_REGULAR, true);

        for (i, (lbl, val, sub, accent, ratio)) in tiles.iter().enumerate() {
            let tx = pad_x + i as f64 * (tile_w + tile_gap);
            let rect = Rect::new(tx, tiles_y, tile_w, tiles_h);
            fill_and_stroke_rounded_rect(
                rect,
                5.5,
                c.pill_bg,
                c.accent_border(*accent),
                c.pill_border_w,
            );
            draw_text(
                lbl,
                Rect::new(tx + 4.0, tiles_y + 2.5, 28.0, 9.0),
                lbl_font,
                c.tertiary_label,
                TextAlign::Left,
            );
            draw_text(
                sub,
                Rect::new(tx + 28.0, tiles_y + 2.5, tile_w - 32.0, 9.0),
                sub_font,
                c.tertiary_label,
                TextAlign::Right,
            );
            draw_text(
                val,
                Rect::new(tx + 3.0, tiles_y + 12.5, tile_w - 6.0, 13.0),
                val_font,
                c.label,
                TextAlign::Center,
            );
            if *ratio > 0.0 {
                let track = Rect::new(tx + 5.0, tiles_y + tiles_h - 4.5, tile_w - 10.0, 2.0);
                fill_rounded_rect(track, 1.0, c.track_fill);
                fill_rounded_rect(
                    Rect::new(track.x, track.y, (track.w * ratio).max(2.0), track.h),
                    1.0,
                    *accent,
                );
            }
        }

        // 3. Bottom Sparkline Strip (Left micro-legend + unobstructed CPU/GPU area sparkline)
        let spark_y = 63.0;
        let spark_h = (h - spark_y - 7.0).max(18.0);
        let spark_box = Rect::new(pad_x, spark_y, inner_w, spark_h);
        fill_and_stroke_rounded_rect(
            spark_box,
            5.0,
            c.chart_bg,
            c.sub_border,
            c.sub_border_w,
        );

        let leg_font = ns_font(7.0, FONT_WEIGHT_SEMIBOLD, false);
        let plot = if c.grayscale {
            draw_line_swatch(
                spark_box.x + 5.5,
                spark_box.y + 6.5,
                9.0,
                1.35,
                c.blue,
                LineStyle::Solid,
            );
            draw_text(
                "CPU",
                Rect::new(spark_box.x + 17.0, spark_box.y + 2.0, 24.0, 9.0),
                leg_font,
                c.secondary_label,
                TextAlign::Left,
            );
            draw_line_swatch(
                spark_box.x + 5.5,
                spark_box.y + spark_h - 6.5,
                9.0,
                1.25,
                c.teal,
                LineStyle::Dashed,
            );
            draw_text(
                "GPU",
                Rect::new(spark_box.x + 17.0, spark_box.y + spark_h - 11.0, 24.0, 9.0),
                leg_font,
                c.secondary_label,
                TextAlign::Left,
            );

            Rect::new(
                spark_box.x + 43.0,
                spark_box.y + 3.0,
                (spark_box.w - 47.0).max(20.0),
                spark_box.h - 6.0,
            )
        } else {
            draw_circle_dot(spark_box.x + 7.0, spark_box.y + 6.5, 2.0, c.blue);
            draw_text(
                "CPU",
                Rect::new(spark_box.x + 11.5, spark_box.y + 2.0, 26.0, 9.0),
                leg_font,
                c.secondary_label,
                TextAlign::Left,
            );
            draw_circle_dot(spark_box.x + 7.0, spark_box.y + spark_h - 6.5, 2.0, c.purple);
            draw_text(
                "GPU",
                Rect::new(spark_box.x + 11.5, spark_box.y + spark_h - 11.0, 26.0, 9.0),
                leg_font,
                c.secondary_label,
                TextAlign::Left,
            );

            Rect::new(
                spark_box.x + 38.0,
                spark_box.y + 3.0,
                (spark_box.w - 42.0).max(20.0),
                spark_box.h - 6.0,
            )
        };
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

        if c.grayscale {
            if !s.history.gpu_load.is_empty() {
                let pts = normalize_series(&s.history.gpu_load, plot, ChartRange::PERCENT);
                draw_line_series_styled(&pts, c.teal, 1.25, LineStyle::Dashed);
            }
            if !s.history.cpu_load.is_empty() {
                let pts = normalize_series(&s.history.cpu_load, plot, ChartRange::PERCENT);
                draw_area_series_styled(&pts, plot.bottom(), c.blue, 1.4, 0.16, 0.02, LineStyle::Solid);
            } else if !s.history.soc_power_w.is_empty() {
                let range = compute_auto_range(&[&s.history.soc_power_w], Some(0.0), 10.0, 1.15);
                let pts = normalize_series(&s.history.soc_power_w, plot, range);
                draw_area_series_styled(&pts, plot.bottom(), c.orange, 1.4, 0.16, 0.02, LineStyle::Solid);
            }
        } else {
            if !s.history.gpu_load.is_empty() {
                let pts = normalize_series(&s.history.gpu_load, plot, ChartRange::PERCENT);
                draw_line_series(&pts, ThemeColors::with_alpha(c.purple, 0.85), 1.15);
            }
            if !s.history.cpu_load.is_empty() {
                let pts = normalize_series(&s.history.cpu_load, plot, ChartRange::PERCENT);
                draw_area_series(&pts, plot.bottom(), c.blue, 1.4, 0.25, 0.02);
            } else if !s.history.soc_power_w.is_empty() {
                let range = compute_auto_range(&[&s.history.soc_power_w], Some(0.0), 10.0, 1.15);
                let pts = normalize_series(&s.history.soc_power_w, plot, range);
                draw_area_series(&pts, plot.bottom(), c.orange, 1.4, 0.25, 0.02);
            }
        }
    }
    let _ = CardKind::Header;
}

const HUD_PREVIEW_BG_CLASS: &str = "MacMonHudPreviewBgView";
const IVAR_HUD_PREVIEW_DARK: &str = "_macmonHudPrevDark";
const IVAR_HUD_PREVIEW_MARGIN: &str = "_macmonHudPrevMargin";
static REGISTER_HUD_PREVIEW_BG: Once = Once::new();

fn ensure_hud_preview_bg_class() -> &'static Class {
    REGISTER_HUD_PREVIEW_BG.call_once(|| {
        let superclass = Class::get("NSView").expect("NSView");
        let mut decl = ClassDecl::new(HUD_PREVIEW_BG_CLASS, superclass)
            .expect("register MacMonHudPreviewBgView");
        decl.add_ivar::<BOOL>(IVAR_HUD_PREVIEW_DARK);
        decl.add_ivar::<f64>(IVAR_HUD_PREVIEW_MARGIN);
        unsafe {
            decl.add_method(
                sel!(isFlipped),
                hud_view_is_flipped as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(drawRect:),
                hud_preview_bg_draw_rect as extern "C" fn(&Object, Sel, NSRect),
            );
        }
        decl.register();
    });
    Class::get(HUD_PREVIEW_BG_CLASS).expect("MacMonHudPreviewBgView")
}

extern "C" fn hud_preview_bg_draw_rect(this: &Object, _cmd: Sel, _dirty: NSRect) {
    with_autorelease_pool(|| unsafe {
        let bounds: NSRect = msg_send![this, bounds];
        let dark: BOOL = *this.get_ivar(IVAR_HUD_PREVIEW_DARK);
        let margin: f64 = *this.get_ivar(IVAR_HUD_PREVIEW_MARGIN);
        let is_dark = dark != NO;

        let color_cls = Class::get("NSColor").expect("NSColor");
        let backdrop: Id = if is_dark {
            msg_send![color_cls, colorWithSRGBRed:0.105f64 green:0.112f64 blue:0.130f64 alpha:1.0f64]
        } else {
            msg_send![color_cls, colorWithSRGBRed:0.865f64 green:0.880f64 blue:0.905f64 alpha:1.0f64]
        };
        fill_rounded_rect(
            Rect::new(0.0, 0.0, bounds.size.width, bounds.size.height),
            0.0,
            backdrop,
        );

        let glass_bg: Id = if is_dark {
            msg_send![color_cls, colorWithSRGBRed:0.175f64 green:0.182f64 blue:0.198f64 alpha:0.94f64]
        } else {
            msg_send![color_cls, colorWithSRGBRed:0.955f64 green:0.960f64 blue:0.972f64 alpha:0.94f64]
        };
        fill_rounded_rect(
            Rect::new(margin, margin, HUD_WIDTH, HUD_HEIGHT),
            HUD_CORNER_RADIUS,
            glass_bg,
        );
    });
}

fn noop_preview_close() {}

/// Renders an offscreen 2x Retina preview PNG of the Floating HUD in Dark or Light Aqua.
pub fn render_hud_preview_png(
    snapshot: &DashboardSnapshot,
    dark_mode: bool,
    out_path: &Path,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create output directory: {e}"))?;
        }
    }

    with_autorelease_pool(|| unsafe {
        let margin = 12.0;
        let canvas_w = HUD_WIDTH + margin * 2.0;
        let canvas_h = HUD_HEIGHT + margin * 2.0;

        let app_cls = Class::get("NSAppearance").ok_or("NSAppearance missing")?;
        let app_name = if dark_mode {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        };
        let appearance: Id = msg_send![app_cls, appearanceNamed: app_name];
        if appearance.is_null() {
            return Err("failed to resolve NSAppearance".to_string());
        }
        let prev: Id = msg_send![app_cls, currentAppearance];
        let _: () = msg_send![app_cls, setCurrentAppearance: appearance];

        // Real flipped NSView container + real MacMonHudView rendered via cacheDisplayInRect
        let bg_cls = ensure_hud_preview_bg_class();
        let canvas: Id = msg_send![bg_cls, alloc];
        let canvas_frame = NSRect::new(0.0, 0.0, canvas_w, canvas_h);
        let canvas: Id = msg_send![canvas, initWithFrame: canvas_frame];
        let canvas: Id = msg_send![canvas, autorelease];
        let _: () = msg_send![canvas, setAppearance: appearance];
        {
            let obj = &mut *canvas;
            obj.set_ivar(IVAR_HUD_PREVIEW_DARK, if dark_mode { YES } else { NO });
            obj.set_ivar(IVAR_HUD_PREVIEW_MARGIN, margin);
        }

        let (view_cls, _) = ensure_hud_classes();
        let shared_state = Arc::new(Mutex::new(snapshot.clone()));
        let hud_view: Id = msg_send![view_cls, alloc];
        let hud_view: Id =
            msg_send![hud_view, initWithFrame: NSRect::new(margin, margin, HUD_WIDTH, HUD_HEIGHT)];
        let hud_view: Id = msg_send![hud_view, autorelease];
        let _: () = msg_send![hud_view, setAppearance: appearance];
        {
            let obj = &mut *hud_view;
            let boxed = Box::into_raw(Box::new(shared_state)) as *mut c_void;
            obj.set_ivar(IVAR_HUD_STATE, boxed);
            obj.set_ivar(
                IVAR_HUD_CLOSE_CB,
                (noop_preview_close as HudCloseCallback) as usize,
            );
        }
        let _: () = msg_send![canvas, addSubview: hud_view];

        let scale = 2.0_f64;
        let rep_cls = Class::get("NSBitmapImageRep").ok_or("NSBitmapImageRep missing")?;
        let rep: Id = msg_send![rep_cls, alloc];
        let color_space = ns_string_auto("NSCalibratedRGBColorSpace");
        let rep: Id = msg_send![
            rep,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>()
            pixelsWide: (canvas_w * scale).ceil() as isize
            pixelsHigh: (canvas_h * scale).ceil() as isize
            bitsPerSample: 8isize
            samplesPerPixel: 4isize
            hasAlpha: YES as BOOL
            isPlanar: NO as BOOL
            colorSpaceName: color_space
            bytesPerRow: 0isize
            bitsPerPixel: 0isize
        ];
        if rep.is_null() {
            let _: () = msg_send![app_cls, setCurrentAppearance: prev];
            return Err("failed to allocate HUD preview bitmap".to_string());
        }
        let rep: Id = msg_send![rep, autorelease];
        let _: () = msg_send![rep, setSize: NSSize { width: canvas_w, height: canvas_h }];

        let _: () = msg_send![canvas, cacheDisplayInRect:canvas_frame toBitmapImageRep:rep];
        let _: () = msg_send![app_cls, setCurrentAppearance: prev];

        let dict_cls = Class::get("NSDictionary").ok_or("NSDictionary missing")?;
        let empty_props: Id = msg_send![dict_cls, dictionary];
        let png_data: Id = msg_send![
            rep,
            representationUsingType: NS_BITMAP_IMAGE_FILE_TYPE_PNG
            properties: empty_props
        ];
        if png_data.is_null() {
            return Err("failed to encode HUD PNG".to_string());
        }
        let len: usize = msg_send![png_data, length];
        let bytes_ptr: *const u8 = msg_send![png_data, bytes];
        let slice = std::slice::from_raw_parts(bytes_ptr, len);
        std::fs::write(out_path, slice)
            .map_err(|e| format!("failed to write HUD PNG to {}: {e}", out_path.display()))
    })
}
