//! Crisp Retina 2x macOS menu bar mini-graph template `NSImage` renderer.
//!
//! Draws a compact rounded CPU sparkline box beside a vertical RAM utilization
//! bar in AppKit template mode (`setTemplate: YES`), so macOS automatically
//! tints it crisp white on dark menu bars, pure black on light menu bars, and
//! adapts seamlessly on hover/highlight.

#![allow(unexpected_cfgs)]

use super::layout::{normalize_series, ChartRange, Rect};
use super::objc_helpers::{ns_string_auto, Id, NSPoint, NSRect, NSSize};
use objc::runtime::{Class, BOOL, NO, YES};

/// Logical point size of the menu bar mini-graph widget (`30 x 16` pt, `60 x 32` px @ 2x).
pub const MENUBAR_WIDGET_W: f64 = 30.0;
pub const MENUBAR_WIDGET_H: f64 = 16.0;

const NS_LINE_CAP_ROUND: usize = 1;
const NS_LINE_JOIN_ROUND: usize = 1;

/// Renders a crisp 2x Retina template `NSImage` combining a compact CPU sparkline
/// (left ~21pt) and a sleek vertical RAM bar (right ~5pt).
///
/// Returned `NSImage*` is **autoreleased**; call within `with_autorelease_pool`
/// so repeated ticks leak zero memory.
pub fn render_menubar_widget_image(cpu_history: &[f32], cpu_pct: f32, ram_pct: f32) -> Id {
    render_menubar_widget_image_with_contrast(cpu_history, cpu_pct, ram_pct, false)
}

pub fn render_menubar_widget_image_with_contrast(
    cpu_history: &[f32],
    cpu_pct: f32,
    ram_pct: f32,
    high_contrast: bool,
) -> Id {
    unsafe {
        let scale = 2.0_f64;
        let pixels_w = (MENUBAR_WIDGET_W * scale).round() as isize;
        let pixels_h = (MENUBAR_WIDGET_H * scale).round() as isize;

        let rep_cls = Class::get("NSBitmapImageRep").expect("NSBitmapImageRep");
        let rep: Id = msg_send![rep_cls, alloc];
        let color_space = ns_string_auto("NSCalibratedRGBColorSpace");
        let rep: Id = msg_send![
            rep,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>()
            pixelsWide: pixels_w
            pixelsHigh: pixels_h
            bitsPerSample: 8isize
            samplesPerPixel: 4isize
            hasAlpha: YES as BOOL
            isPlanar: NO as BOOL
            colorSpaceName: color_space
            bytesPerRow: 0isize
            bitsPerPixel: 0isize
        ];
        let rep: Id = msg_send![rep, autorelease];

        let logical_size = NSSize {
            width: MENUBAR_WIDGET_W,
            height: MENUBAR_WIDGET_H,
        };
        let _: () = msg_send![rep, setSize: logical_size];

        let gc_cls = Class::get("NSGraphicsContext").expect("NSGraphicsContext");
        let ctx: Id = msg_send![gc_cls, graphicsContextWithBitmapImageRep: rep];
        if !ctx.is_null() {
            let _: () = msg_send![gc_cls, saveGraphicsState];
            let _: () = msg_send![gc_cls, setCurrentContext: ctx];
            let _: () = msg_send![ctx, setShouldAntialias: YES as BOOL];

            draw_menubar_widget_content(cpu_history, cpu_pct, ram_pct, high_contrast);

            let _: () = msg_send![ctx, flushGraphics];
            let _: () = msg_send![gc_cls, restoreGraphicsState];
        }

        let img_cls = Class::get("NSImage").expect("NSImage");
        let img: Id = msg_send![img_cls, alloc];
        let img: Id = msg_send![img, initWithSize: logical_size];
        let img: Id = msg_send![img, autorelease];
        let _: () = msg_send![img, addRepresentation: rep];
        let _: () = msg_send![img, setTemplate: YES as BOOL];
        img
    }
}

/// Draws the vector widget in non-flipped `NSBitmapImageRep` coordinates
/// (`y = 0` at bottom, `y = 16` at top) using black + alpha for template rendering.
unsafe fn draw_menubar_widget_content(
    cpu_history: &[f32],
    cpu_pct: f32,
    ram_pct: f32,
    high_contrast: bool,
) {
    unsafe {
        let color_cls = Class::get("NSColor").expect("NSColor");
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");

        let black: Id = msg_send![color_cls, blackColor];
        let border_col: Id = msg_send![
            black,
            colorWithAlphaComponent: if high_contrast { 0.85f64 } else { 0.55f64 }
        ];
        let bg_col: Id = msg_send![black, colorWithAlphaComponent: 0.12f64];
        let area_col: Id = msg_send![black, colorWithAlphaComponent: 0.32f64];
        let ram_track_col: Id = msg_send![black, colorWithAlphaComponent: 0.20f64];
        let solid_col: Id = msg_send![black, colorWithAlphaComponent: 0.96f64];

        // 1. Left rounded CPU sparkline frame (`21.5 x 12.0` pt, centered vertically at y=2..14)
        let box_rect = NSRect::new(0.5, 2.0, 21.5, 12.0);
        let box_path: Id =
            msg_send![bp_cls, bezierPathWithRoundedRect:box_rect xRadius:2.5f64 yRadius:2.5f64];
        let _: () = msg_send![bg_col, setFill];
        let _: () = msg_send![box_path, fill];

        // Clip sparkline fill cleanly inside the rounded box
        let gc_cls = Class::get("NSGraphicsContext").expect("NSGraphicsContext");
        let _: () = msg_send![gc_cls, saveGraphicsState];
        let _: () = msg_send![box_path, addClip];

        // Take last 24 samples so mini-graph stays crisp & uncluttered at 20pt width
        let fallback = [cpu_pct.clamp(0.0, 100.0), cpu_pct.clamp(0.0, 100.0)];
        let slice: &[f32] = if cpu_history.len() >= 2 {
            let start = cpu_history.len().saturating_sub(24);
            &cpu_history[start..]
        } else {
            &fallback
        };

        // Note: `normalize_series` produces top-down y; flip into bottom-up bitmap y.
        let inner = Rect::new(1.5, 3.0, 19.5, 9.5);
        let flipped_pts = normalize_series(slice, inner, ChartRange::PERCENT);
        let pts: Vec<NSPoint> = flipped_pts
            .into_iter()
            .map(|p| {
                let bottom_up_y = inner.y + (inner.bottom() - p.y);
                NSPoint {
                    x: p.x,
                    y: bottom_up_y,
                }
            })
            .collect();

        if pts.len() >= 2 {
            // Subtle area fill under sparkline
            let area: Id = msg_send![bp_cls, bezierPath];
            let _: () = msg_send![area, moveToPoint: NSPoint { x: pts[0].x, y: 2.0 }];
            for &p in &pts {
                let _: () = msg_send![area, lineToPoint: p];
            }
            let _: () = msg_send![area, lineToPoint: NSPoint { x: pts[pts.len() - 1].x, y: 2.0 }];
            let _: () = msg_send![area, closePath];
            let _: () = msg_send![area_col, setFill];
            let _: () = msg_send![area, fill];

            // Crisp 1.15pt sparkline stroke
            let line: Id = msg_send![bp_cls, bezierPath];
            let _: () = msg_send![line, setLineWidth: 1.15f64];
            let _: () = msg_send![line, setLineCapStyle: NS_LINE_CAP_ROUND];
            let _: () = msg_send![line, setLineJoinStyle: NS_LINE_JOIN_ROUND];
            let _: () = msg_send![line, moveToPoint: pts[0]];
            for &p in &pts[1..] {
                let _: () = msg_send![line, lineToPoint: p];
            }
            let _: () = msg_send![solid_col, setStroke];
            let _: () = msg_send![line, stroke];
        }

        let _: () = msg_send![gc_cls, restoreGraphicsState];

        // Hairline rounded border around CPU box
        let _: () = msg_send![box_path, setLineWidth: if high_contrast { 1.15f64 } else { 0.9f64 }];
        let _: () = msg_send![border_col, setStroke];
        let _: () = msg_send![box_path, stroke];

        // 2. Right sleek vertical RAM utilization bar (`4.5 x 12.0` pt)
        let ram_rect = NSRect::new(24.5, 2.0, 4.5, 12.0);
        let ram_track: Id =
            msg_send![bp_cls, bezierPathWithRoundedRect:ram_rect xRadius:1.5f64 yRadius:1.5f64];
        let _: () = msg_send![ram_track_col, setFill];
        let _: () = msg_send![ram_track, fill];

        let ram_ratio = if ram_pct.is_finite() {
            (ram_pct as f64 / 100.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill_h = (ram_ratio * 12.0).max(if ram_ratio > 0.02 { 1.5 } else { 0.0 });
        if fill_h > 0.0 {
            let _: () = msg_send![gc_cls, saveGraphicsState];
            let _: () = msg_send![ram_track, addClip];
            let fill_rect = NSRect::new(24.5, 2.0, 4.5, fill_h);
            let fill_path: Id = msg_send![bp_cls, bezierPathWithRect: fill_rect];
            let _: () = msg_send![solid_col, setFill];
            let _: () = msg_send![fill_path, fill];
            let _: () = msg_send![gc_cls, restoreGraphicsState];
        }

        let _: () = msg_send![ram_track, setLineWidth: if high_contrast { 1.05f64 } else { 0.85f64 }];
        let _: () = msg_send![border_col, setStroke];
        let _: () = msg_send![ram_track, stroke];
    }
}
