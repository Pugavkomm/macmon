//! Strict Objective-C memory-hygiene helpers, AppKit geometry structs,
//! dynamic Dark/Light Mode palette, and vector/typography drawing primitives.
//!
//! Every temporary Objective-C object created in this module is either a
//! factory-autoreleased object or explicitly sent `autorelease`, so repeated
//! ticks inside `with_autorelease_pool` leak zero memory.

#![allow(unexpected_cfgs)]

use super::layout::{Point, Rect};
use objc::runtime::{Class, Object, BOOL, YES};
use objc::{Encode, Encoding};
use std::ffi::c_void;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSFontAttributeName: Id;
    static NSForegroundColorAttributeName: Id;
    static NSParagraphStyleAttributeName: Id;
    pub(crate) static NSAppearanceNameAqua: Id;
    pub(crate) static NSAppearanceNameDarkAqua: Id;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

pub type Id = *mut Object;
pub const NIL: Id = std::ptr::null_mut();

/// RAII guard that guarantees `objc_autoreleasePoolPop` runs even on unwind.
struct AutoreleasePoolGuard(*mut c_void);

impl Drop for AutoreleasePoolGuard {
    fn drop(&mut self) {
        unsafe {
            objc_autoreleasePoolPop(self.0);
        }
    }
}

/// Runs `f` inside a fresh Objective-C `@autoreleasepool` block.
///
/// Use around every periodic timer tick, `drawRect:`, and offscreen render so
/// temporary `NSString`, `NSColor`, `NSBezierPath`, `NSImage`, and `NSDictionary`
/// instances are reclaimed immediately.
pub fn with_autorelease_pool<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let pool = unsafe { objc_autoreleasePoolPush() };
    let _guard = AutoreleasePoolGuard(pool);
    f()
}

/// Creates an **autoreleased** `NSString` from a Rust UTF-8 string slice.
///
/// Must be called within an active autorelease pool (e.g. `with_autorelease_pool`).
/// Never leaks when called on every tick.
pub fn ns_string_auto(s: &str) -> Id {
    unsafe {
        let cls = Class::get("NSString").expect("NSString class");
        let obj: Id = msg_send![cls, alloc];
        let bytes = s.as_ptr() as *const c_void;
        let utf8_encoding: usize = 4; // NSUTF8StringEncoding
        let initialized: Id =
            msg_send![obj, initWithBytes:bytes length:s.len() encoding:utf8_encoding];
        msg_send![initialized, autorelease]
    }
}

// ============================================================================
// Core AppKit Geometry Types (ARM64 & x86_64 64-bit CGFloat = f64)
// ============================================================================

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NSPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NSSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NSRect {
    pub origin: NSPoint,
    pub size: NSSize,
}

impl NSRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: NSPoint { x, y },
            size: NSSize { width, height },
        }
    }

    pub const fn from_rect(r: Rect) -> Self {
        Self::new(r.x, r.y, r.w, r.h)
    }
}

unsafe impl Encode for NSPoint {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGPoint=dd}") }
    }
}

unsafe impl Encode for NSSize {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGSize=dd}") }
    }
}

unsafe impl Encode for NSRect {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGRect={CGPoint=dd}{CGSize=dd}}") }
    }
}

// ============================================================================
// Typography Helpers
// ============================================================================

pub const FONT_WEIGHT_REGULAR: f64 = 0.0;
pub const FONT_WEIGHT_MEDIUM: f64 = 0.23;
pub const FONT_WEIGHT_SEMIBOLD: f64 = 0.30;
pub const FONT_WEIGHT_BOLD: f64 = 0.40;

/// Returns an autoreleased macOS system `NSFont` with optional tabular (monospaced) digits.
pub fn ns_font(size: f64, weight: f64, monospaced_digits: bool) -> Id {
    unsafe {
        let cls = Class::get("NSFont").expect("NSFont class");
        if monospaced_digits {
            msg_send![cls, monospacedDigitSystemFontOfSize:size weight:weight]
        } else {
            msg_send![cls, systemFontOfSize:size weight:weight]
        }
    }
}

/// Text horizontal alignment (handles macOS ARM64 vs x86_64 `NSTextAlignment` ABI values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

impl TextAlign {
    #[inline]
    fn as_ns_alignment(self) -> isize {
        // See macOS SDK TargetConditionals.h + NSText.h:
        // On Apple Silicon (!x86_64), TARGET_ABI_USES_IOS_VALUES == 1 -> Center=1, Right=2.
        // On x86_64 macOS, TARGET_ABI_USES_IOS_VALUES == 0 -> Right=1, Center=2.
        #[cfg(target_arch = "x86_64")]
        match self {
            TextAlign::Left => 0,
            TextAlign::Right => 1,
            TextAlign::Center => 2,
        }
        #[cfg(not(target_arch = "x86_64"))]
        match self {
            TextAlign::Left => 0,
            TextAlign::Center => 1,
            TextAlign::Right => 2,
        }
    }
}

// ============================================================================
// Dynamic Dark & Light Mode System Color Palette
// ============================================================================

/// Stroke dash styles used to distinguish multi-series chart curves (especially in Grayscale mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
    DashDot,
}

impl LineStyle {
    pub fn dash_pattern(self) -> &'static [f64] {
        match self {
            Self::Solid => &[],
            Self::Dashed => &[5.0, 3.8],
            Self::Dotted => &[0.6, 3.4],
            Self::DashDot => &[5.5, 3.2, 0.6, 3.2],
        }
    }
}

unsafe fn is_dark_drawing_appearance(label: Id) -> bool {
    unsafe {
        if let Some(cs_cls) = Class::get("NSColorSpace") {
            let srgb_cs: Id = msg_send![cs_cls, sRGBColorSpace];
            if !srgb_cs.is_null() {
                let converted: Id = msg_send![label, colorUsingColorSpace: srgb_cs];
                if !converted.is_null() {
                    let r: f64 = msg_send![converted, redComponent];
                    return r > 0.5;
                }
            }
        }
        true
    }
}

/// Dynamic macOS `NSColor` palette that resolves automatically for both
/// Light Aqua and Dark Aqua menu appearances.
#[derive(Clone, Copy)]
pub struct ThemeColors {
    pub label: Id,
    pub secondary_label: Id,
    pub tertiary_label: Id,
    pub separator: Id,

    pub blue: Id,
    pub teal: Id,
    pub green: Id,
    pub orange: Id,
    pub red: Id,
    pub purple: Id,
    pub indigo: Id,
    pub yellow: Id,
    pub amber: Id,

    // Adaptive translucent surfaces derived from dynamic `labelColor`
    pub card_fill: Id,
    pub card_border: Id,
    pub card_border_w: f64,
    pub sub_border: Id,
    pub sub_border_w: f64,
    pub pill_border_alpha: f64,
    pub pill_border_w: f64,
    pub divider_w: f64,
    pub hud_border: Id,
    pub hud_border_w: f64,
    pub chart_bg: Id,
    pub track_fill: Id,
    pub grid_line: Id,
    pub pill_bg: Id,
    pub high_contrast: bool,
    pub grayscale: bool,
}

impl ThemeColors {
    /// Fetches autoreleased dynamic macOS system colors using standard border tokens.
    pub fn current() -> Self {
        Self::for_options(false, false)
    }

    /// Fetches autoreleased dynamic macOS system colors with standard or high-contrast borders.
    pub fn for_contrast(high_contrast: bool) -> Self {
        Self::for_options(high_contrast, false)
    }

    /// Fetches autoreleased dynamic macOS system colors for contrast and theme style options.
    pub fn for_options(high_contrast: bool, grayscale: bool) -> Self {
        unsafe {
            let cls = Class::get("NSColor").expect("NSColor class");
            let label: Id = msg_send![cls, labelColor];
            let secondary_label: Id = msg_send![cls, secondaryLabelColor];
            let tertiary_label: Id = msg_send![cls, tertiaryLabelColor];
            let separator: Id = msg_send![cls, separatorColor];

            let (blue, teal, green, orange, red, purple, indigo, yellow, amber) = if grayscale {
                let dark = is_dark_drawing_appearance(label);
                let g = |v: f64| -> Id {
                    msg_send![cls, colorWithSRGBRed:v green:v blue:v alpha:1.0f64]
                };
                if dark {
                    (
                        g(0.90), // blue
                        g(0.56), // teal
                        g(0.74), // green
                        g(0.84), // orange
                        g(0.96), // red
                        g(0.48), // purple
                        g(0.62), // indigo
                        g(0.80), // yellow
                        g(0.68), // amber
                    )
                } else {
                    (
                        g(0.18), // blue
                        g(0.52), // teal
                        g(0.34), // green
                        g(0.24), // orange
                        g(0.10), // red
                        g(0.60), // purple
                        g(0.46), // indigo
                        g(0.28), // yellow
                        g(0.40), // amber
                    )
                }
            } else {
                let blue: Id = msg_send![cls, systemBlueColor];
                let teal: Id = msg_send![cls, systemTealColor];
                let green: Id = msg_send![cls, systemGreenColor];
                let orange: Id = msg_send![cls, systemOrangeColor];
                let red: Id = msg_send![cls, systemRedColor];
                let purple: Id = msg_send![cls, systemPurpleColor];
                let indigo: Id = msg_send![cls, systemIndigoColor];
                let yellow: Id = msg_send![cls, systemYellowColor];
                let amber: Id =
                    msg_send![cls, colorWithSRGBRed:0.95f64 green:0.66f64 blue:0.10f64 alpha:1.0f64];
                (blue, teal, green, orange, red, purple, indigo, yellow, amber)
            };

            let (
                card_fill_a,
                card_border_a,
                card_border_w,
                sub_border_a,
                sub_border_w,
                pill_border_alpha,
                pill_border_w,
                grid_line_a,
                divider_w,
                hud_border_a,
                hud_border_w,
                track_fill_a,
            ) = if high_contrast {
                (0.06, 0.28, 1.0, 0.20, 0.85, 0.58, 0.9, 0.16, 0.85, 0.34, 1.25, 0.13)
            } else {
                (0.055, 0.11, 0.5, 0.08, 0.5, 0.32, 0.5, 0.10, 0.5, 0.16, 0.75, 0.11)
            };

            let card_fill: Id = msg_send![label, colorWithAlphaComponent: card_fill_a];
            let card_border: Id = msg_send![label, colorWithAlphaComponent: card_border_a];
            let sub_border: Id = msg_send![label, colorWithAlphaComponent: sub_border_a];
            let hud_border: Id = msg_send![label, colorWithAlphaComponent: hud_border_a];
            let chart_bg: Id = msg_send![label, colorWithAlphaComponent: 0.04f64];
            let track_fill: Id = msg_send![label, colorWithAlphaComponent: track_fill_a];
            let grid_line: Id = msg_send![label, colorWithAlphaComponent: grid_line_a];
            let pill_bg: Id = msg_send![label, colorWithAlphaComponent: 0.065f64];

            Self {
                label,
                secondary_label,
                tertiary_label,
                separator,
                blue,
                teal,
                green,
                orange,
                red,
                purple,
                indigo,
                yellow,
                amber,
                card_fill,
                card_border,
                card_border_w,
                sub_border,
                sub_border_w,
                pill_border_alpha,
                pill_border_w,
                divider_w,
                hud_border,
                hud_border_w,
                chart_bg,
                track_fill,
                grid_line,
                pill_bg,
                high_contrast,
                grayscale,
            }
        }
    }

    pub fn with_alpha(color: Id, alpha: f64) -> Id {
        unsafe { msg_send![color, colorWithAlphaComponent: alpha] }
    }

    pub fn accent_border(&self, accent: Id) -> Id {
        Self::with_alpha(accent, self.pill_border_alpha)
    }
}

// ============================================================================
// Anti-Aliased Vector & Typography Drawing Primitives
// ============================================================================

const NS_LINE_CAP_ROUND: usize = 1;
const NS_LINE_JOIN_ROUND: usize = 1;
const NS_LINE_BREAK_TRUNCATING_TAIL: usize = 4;

pub unsafe fn save_graphics_state() {
    unsafe {
        let cls = Class::get("NSGraphicsContext").expect("NSGraphicsContext");
        let _: () = msg_send![cls, saveGraphicsState];
    }
}

pub unsafe fn restore_graphics_state() {
    unsafe {
        let cls = Class::get("NSGraphicsContext").expect("NSGraphicsContext");
        let _: () = msg_send![cls, restoreGraphicsState];
    }
}

pub unsafe fn fill_rounded_rect(rect: Rect, radius: f64, fill_color: Id) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let r = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let path: Id = msg_send![bp_cls, bezierPathWithRoundedRect:NSRect::from_rect(rect) xRadius:r yRadius:r];
        let _: () = msg_send![fill_color, setFill];
        let _: () = msg_send![path, fill];
    }
}

pub unsafe fn stroke_rounded_rect(rect: Rect, radius: f64, line_width: f64, stroke_color: Id) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let inset = line_width * 0.5;
        let inner = Rect::new(
            rect.x + inset,
            rect.y + inset,
            (rect.w - line_width).max(0.0),
            (rect.h - line_width).max(0.0),
        );
        let r = radius.min(inner.w * 0.5).min(inner.h * 0.5).max(0.0);
        let path: Id = msg_send![bp_cls, bezierPathWithRoundedRect:NSRect::from_rect(inner) xRadius:r yRadius:r];
        let _: () = msg_send![path, setLineWidth: line_width];
        let _: () = msg_send![stroke_color, setStroke];
        let _: () = msg_send![path, stroke];
    }
}

pub unsafe fn fill_and_stroke_rounded_rect(
    rect: Rect,
    radius: f64,
    fill_color: Id,
    stroke_color: Id,
    line_width: f64,
) {
    unsafe {
        fill_rounded_rect(rect, radius, fill_color);
        stroke_rounded_rect(rect, radius, line_width, stroke_color);
    }
}

pub unsafe fn draw_line(p1: Point, p2: Point, line_width: f64, color: Id, dashed: bool) {
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let path: Id = msg_send![bp_cls, bezierPath];
        let _: () = msg_send![path, setLineWidth: line_width];
        let _: () = msg_send![path, setLineCapStyle: NS_LINE_CAP_ROUND];
        if dashed {
            let pattern: [f64; 2] = [2.5, 2.5];
            let _: () = msg_send![path, setLineDash:pattern.as_ptr() count:2isize phase:0.0f64];
        }
        let _: () = msg_send![path, moveToPoint: NSPoint { x: p1.x, y: p1.y }];
        let _: () = msg_send![path, lineToPoint: NSPoint { x: p2.x, y: p2.y }];
        let _: () = msg_send![color, setStroke];
        let _: () = msg_send![path, stroke];
    }
}

pub unsafe fn draw_circle_dot(cx: f64, cy: f64, radius: f64, color: Id) {
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let r = NSRect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
        let path: Id = msg_send![bp_cls, bezierPathWithOvalInRect: r];
        let _: () = msg_send![color, setFill];
        let _: () = msg_send![path, fill];
    }
}

/// Builds an autoreleased text attributes `NSDictionary`.
unsafe fn text_attributes(font: Id, color: Id, align: TextAlign) -> Id {
    unsafe {
        let ps_cls = Class::get("NSMutableParagraphStyle").expect("NSMutableParagraphStyle");
        let ps: Id = msg_send![ps_cls, alloc];
        let ps: Id = msg_send![ps, init];
        let ps: Id = msg_send![ps, autorelease];
        let _: () = msg_send![ps, setAlignment: align.as_ns_alignment()];
        let _: () = msg_send![ps, setLineBreakMode: NS_LINE_BREAK_TRUNCATING_TAIL];

        let keys: [Id; 3] = [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let vals: [Id; 3] = [font, color, ps];

        let dict_cls = Class::get("NSDictionary").expect("NSDictionary");
        msg_send![dict_cls, dictionaryWithObjects:vals.as_ptr() forKeys:keys.as_ptr() count:3usize]
    }
}

/// Measures the single-line rendered width of `text` with `font`.
pub unsafe fn measure_text_width(text: &str, font: Id) -> f64 {
    unsafe {
        let s = ns_string_auto(text);
        let keys: [Id; 1] = [NSFontAttributeName];
        let vals: [Id; 1] = [font];
        let dict_cls = Class::get("NSDictionary").expect("NSDictionary");
        let attrs: Id = msg_send![dict_cls, dictionaryWithObjects:vals.as_ptr() forKeys:keys.as_ptr() count:1usize];
        let size: NSSize = msg_send![s, sizeWithAttributes: attrs];
        size.width
    }
}

/// Draws single-line text inside `rect` with alignment and tail truncation so text never overflows.
pub unsafe fn draw_text(text: &str, rect: Rect, font: Id, color: Id, align: TextAlign) {
    if text.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    unsafe {
        let s = ns_string_auto(text);
        let attrs = text_attributes(font, color, align);
        let _: () = msg_send![s, drawInRect:NSRect::from_rect(rect) withAttributes:attrs];
    }
}

unsafe fn apply_line_style(path: Id, style: LineStyle) {
    let pattern = style.dash_pattern();
    if !pattern.is_empty() {
        unsafe {
            let _: () = msg_send![
                path,
                setLineDash: pattern.as_ptr()
                count: pattern.len() as isize
                phase: 0.0f64
            ];
        }
    }
}

pub unsafe fn draw_line_swatch(
    x: f64,
    cy: f64,
    width: f64,
    line_width: f64,
    color: Id,
    style: LineStyle,
) {
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let path: Id = msg_send![bp_cls, bezierPath];
        let _: () = msg_send![path, setLineWidth: line_width];
        let _: () = msg_send![path, setLineCapStyle: NS_LINE_CAP_ROUND];
        apply_line_style(path, style);
        let _: () = msg_send![path, moveToPoint: NSPoint { x, y: cy }];
        let _: () = msg_send![path, lineToPoint: NSPoint { x: x + width, y: cy }];
        let _: () = msg_send![color, setStroke];
        let _: () = msg_send![path, stroke];
    }
}

/// Draws a smooth anti-aliased line + vertical gradient area fill beneath a normalized series.
pub unsafe fn draw_area_series(
    points: &[Point],
    baseline_y: f64,
    stroke_color: Id,
    stroke_width: f64,
    top_alpha: f64,
    bottom_alpha: f64,
) {
    unsafe {
        draw_area_series_styled(
            points,
            baseline_y,
            stroke_color,
            stroke_width,
            top_alpha,
            bottom_alpha,
            LineStyle::Solid,
        );
    }
}

/// Draws a smooth anti-aliased styled line + optional vertical gradient area fill beneath a normalized series.
pub unsafe fn draw_area_series_styled(
    points: &[Point],
    baseline_y: f64,
    stroke_color: Id,
    stroke_width: f64,
    top_alpha: f64,
    bottom_alpha: f64,
    style: LineStyle,
) {
    if points.len() < 2 {
        return;
    }
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");

        // Build filled area polygon
        if top_alpha > 0.0 {
            let area: Id = msg_send![bp_cls, bezierPath];
            let first = points[0];
            let last = points[points.len() - 1];
            let _: () = msg_send![area, moveToPoint: NSPoint { x: first.x, y: baseline_y }];
            let _: () = msg_send![area, lineToPoint: NSPoint { x: first.x, y: first.y }];
            for p in &points[1..] {
                let _: () = msg_send![area, lineToPoint: NSPoint { x: p.x, y: p.y }];
            }
            let _: () = msg_send![area, lineToPoint: NSPoint { x: last.x, y: baseline_y }];
            let _: () = msg_send![area, closePath];

            let start_c = ThemeColors::with_alpha(stroke_color, top_alpha);
            let end_c = ThemeColors::with_alpha(stroke_color, bottom_alpha);
            let grad_cls = Class::get("NSGradient").expect("NSGradient");
            let grad: Id = msg_send![grad_cls, alloc];
            let grad: Id = msg_send![grad, initWithStartingColor:start_c endingColor:end_c];
            let grad: Id = msg_send![grad, autorelease];
            // In flipped coordinates (y increases downward), angle 90.0 runs top -> bottom.
            let _: () = msg_send![grad, drawInBezierPath:area angle:90.0f64];
        }

        // Stroke crisp polyline on top
        draw_line_series_styled(points, stroke_color, stroke_width, style);
    }
}

/// Draws a smooth anti-aliased solid polyline for a normalized series.
pub unsafe fn draw_line_series(points: &[Point], stroke_color: Id, stroke_width: f64) {
    unsafe {
        draw_line_series_styled(points, stroke_color, stroke_width, LineStyle::Solid);
    }
}

/// Draws a smooth anti-aliased styled polyline (solid, dashed, dotted, dash-dot) for a normalized series.
pub unsafe fn draw_line_series_styled(
    points: &[Point],
    stroke_color: Id,
    stroke_width: f64,
    style: LineStyle,
) {
    if points.len() < 2 {
        return;
    }
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let line: Id = msg_send![bp_cls, bezierPath];
        let _: () = msg_send![line, setLineWidth: stroke_width];
        let _: () = msg_send![line, setLineCapStyle: NS_LINE_CAP_ROUND];
        let _: () = msg_send![line, setLineJoinStyle: NS_LINE_JOIN_ROUND];
        apply_line_style(line, style);
        let _: () = msg_send![line, moveToPoint: NSPoint { x: points[0].x, y: points[0].y }];
        for p in &points[1..] {
            let _: () = msg_send![line, lineToPoint: NSPoint { x: p.x, y: p.y }];
        }
        let _: () = msg_send![stroke_color, setStroke];
        let _: () = msg_send![line, stroke];
    }
}

/// Draws a right-aligned rounded badge pill (optional colored status dot on left) and returns its width.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_pill_badge_right(
    text: &str,
    right_x: f64,
    top_y: f64,
    height: f64,
    font: Id,
    bg_color: Id,
    border_color: Id,
    border_width: f64,
    text_color: Id,
    dot_color: Option<Id>,
) -> f64 {
    unsafe {
        let text_w = measure_text_width(text, font).ceil();
        let dot_extra = if dot_color.is_some() { 9.0 } else { 0.0 };
        let pad_x = 6.5;
        let pill_w = text_w + dot_extra + pad_x * 2.0;
        let x = right_x - pill_w;
        let pill_rect = Rect::new(x, top_y, pill_w, height);
        fill_and_stroke_rounded_rect(pill_rect, 5.0, bg_color, border_color, border_width);

        let text_x = if let Some(dc) = dot_color {
            draw_circle_dot(x + pad_x + 2.5, top_y + height * 0.5, 2.5, dc);
            x + pad_x + dot_extra
        } else {
            x + pad_x
        };

        let text_rect = Rect::new(text_x, top_y + (height - 12.5) * 0.5, text_w + 2.0, 13.0);
        draw_text(text, text_rect, font, text_color, TextAlign::Left);
        pill_w
    }
}

/// Sets clipping region to a rounded rect inside the current graphics context.
pub unsafe fn clip_rounded_rect(rect: Rect, radius: f64) {
    unsafe {
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");
        let r = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let path: Id = msg_send![bp_cls, bezierPathWithRoundedRect:NSRect::from_rect(rect) xRadius:r yRadius:r];
        let _: () = msg_send![path, addClip];
    }
}

/// Helper to query whether the current `NSAppearance` is dark (used only for subtle contrast tweaks).
#[allow(dead_code)]
pub unsafe fn set_view_needs_display(view: Id) {
    if !view.is_null() {
        unsafe {
            let _: () = msg_send![view, setNeedsDisplay: YES as BOOL];
        }
    }
}
