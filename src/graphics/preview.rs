//! Offscreen 2x Retina PNG visual preview renderer for Dark Aqua and Light Aqua.
//!
//! Renders an offscreen container `NSView` stacking all visible dashboard cards
//! (plus a crisp native menu bar preview header showing the live template
//! mini-graph widget) into a 2x Retina `NSBitmapImageRep` and saves a PNG.

#![allow(unexpected_cfgs)]

use super::cards::create_card_view;
use super::layout::{card_height, visible_cards, Point, Rect, CARD_WIDTH};
use super::menubar::{
    render_menubar_widget_image, render_menubar_widget_image_with_contrast, MENUBAR_WIDGET_H,
    MENUBAR_WIDGET_W,
};
use super::model::DashboardSnapshot;
use super::objc_helpers::{
    draw_text, fill_and_stroke_rounded_rect, fill_rounded_rect, measure_text_width, ns_font,
    ns_string_auto, with_autorelease_pool, Id, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSRect, NSSize, TextAlign, FONT_WEIGHT_MEDIUM,
};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use std::path::Path;
use std::sync::{Arc, Mutex, Once};

const PREVIEW_CANVAS_CLASS: &str = "MacMonPreviewCanvasView";
const IVAR_IS_DARK: &str = "_macmonIsDark";
const IVAR_POPOVER_TOP: &str = "_macmonPopoverTop";
const IVAR_POPOVER_H: &str = "_macmonPopoverH";
const IVAR_BAR_TEXT_PTR: &str = "_macmonBarTextPtr";
const IVAR_WIDGET_IMG: &str = "_macmonWidgetImg";
const IVAR_HIGH_CONTRAST: &str = "_macmonHighContrast";

const NS_BITMAP_IMAGE_FILE_TYPE_PNG: usize = 4;

static REGISTER_PREVIEW_CANVAS: Once = Once::new();

fn ensure_preview_canvas_class() -> &'static Class {
    REGISTER_PREVIEW_CANVAS.call_once(|| {
        let superclass = Class::get("NSView").expect("NSView");
        let mut decl = ClassDecl::new(PREVIEW_CANVAS_CLASS, superclass)
            .expect("register MacMonPreviewCanvasView");

        decl.add_ivar::<BOOL>(IVAR_IS_DARK);
        decl.add_ivar::<f64>(IVAR_POPOVER_TOP);
        decl.add_ivar::<f64>(IVAR_POPOVER_H);
        decl.add_ivar::<*mut std::ffi::c_void>(IVAR_BAR_TEXT_PTR);
        decl.add_ivar::<Id>(IVAR_WIDGET_IMG);
        decl.add_ivar::<BOOL>(IVAR_HIGH_CONTRAST);

        unsafe {
            decl.add_method(
                sel!(isFlipped),
                preview_is_flipped as extern "C" fn(&Object, Sel) -> BOOL,
            );
            decl.add_method(
                sel!(drawRect:),
                preview_draw_rect as extern "C" fn(&Object, Sel, NSRect),
            );
            decl.add_method(
                sel!(dealloc),
                preview_dealloc as extern "C" fn(&mut Object, Sel),
            );
        }

        decl.register();
    });
    Class::get(PREVIEW_CANVAS_CLASS).expect("MacMonPreviewCanvasView")
}

extern "C" fn preview_is_flipped(_this: &Object, _cmd: Sel) -> BOOL {
    YES
}

extern "C" fn preview_dealloc(this: &mut Object, _cmd: Sel) {
    unsafe {
        let ptr: *mut std::ffi::c_void = *this.get_ivar(IVAR_BAR_TEXT_PTR);
        if !ptr.is_null() {
            let _ = Box::from_raw(ptr as *mut String);
            this.set_ivar(IVAR_BAR_TEXT_PTR, std::ptr::null_mut::<std::ffi::c_void>());
        }
        let img: Id = *this.get_ivar(IVAR_WIDGET_IMG);
        if !img.is_null() {
            let _: () = msg_send![img, release];
            this.set_ivar(IVAR_WIDGET_IMG, std::ptr::null_mut::<Object>());
        }
        let superclass = Class::get("NSView").expect("NSView");
        let _: () = msg_send![super(this, superclass), dealloc];
    }
}

extern "C" fn preview_draw_rect(this: &Object, _cmd: Sel, _dirty: NSRect) {
    with_autorelease_pool(|| unsafe {
        let bounds: NSRect = msg_send![this, bounds];
        let is_dark: BOOL = *this.get_ivar(IVAR_IS_DARK);
        let dark = is_dark != NO;
        let popover_top: f64 = *this.get_ivar(IVAR_POPOVER_TOP);
        let popover_h: f64 = *this.get_ivar(IVAR_POPOVER_H);
        let text_ptr: *mut std::ffi::c_void = *this.get_ivar(IVAR_BAR_TEXT_PTR);
        let widget_img: Id = *this.get_ivar(IVAR_WIDGET_IMG);
        let hc_flag: BOOL = *this.get_ivar(IVAR_HIGH_CONTRAST);
        let high_contrast = hc_flag != NO;

        let color_cls = Class::get("NSColor").expect("NSColor");

        // 1. Subtle macOS desktop backdrop
        let backdrop: Id = if dark {
            msg_send![color_cls, colorWithSRGBRed:0.105f64 green:0.112f64 blue:0.130f64 alpha:1.0f64]
        } else {
            msg_send![color_cls, colorWithSRGBRed:0.865f64 green:0.880f64 blue:0.905f64 alpha:1.0f64]
        };
        fill_rounded_rect(
            Rect::new(0.0, 0.0, bounds.size.width, bounds.size.height),
            0.0,
            backdrop,
        );

        // 2. Native macOS Menu Bar Strip at top (`26pt` tall) showing template mini-graph widget
        let bar_h = 26.0;
        let bar_bg: Id = if dark {
            msg_send![color_cls, colorWithSRGBRed:0.155f64 green:0.160f64 blue:0.175f64 alpha:0.96f64]
        } else {
            msg_send![color_cls, colorWithSRGBRed:0.965f64 green:0.970f64 blue:0.980f64 alpha:0.96f64]
        };
        fill_rounded_rect(Rect::new(0.0, 0.0, bounds.size.width, bar_h), 0.0, bar_bg);

        let bar_sep: Id = if dark {
            msg_send![color_cls, colorWithSRGBRed:1.0f64 green:1.0f64 blue:1.0f64 alpha:0.10f64]
        } else {
            msg_send![color_cls, colorWithSRGBRed:0.0f64 green:0.0f64 blue:0.0f64 alpha:0.10f64]
        };
        super::objc_helpers::draw_line(
            Point { x: 0.0, y: bar_h - 0.5 },
            Point {
                x: bounds.size.width,
                y: bar_h - 0.5,
            },
            0.5,
            bar_sep,
            false,
        );

        // Draw menu bar highlight capsule + mini-graph widget + status title
        if !text_ptr.is_null() {
            let bar_text = &*(text_ptr as *const String);
            let font = ns_font(12.0, FONT_WEIGHT_MEDIUM, true);
            let text_w = measure_text_width(bar_text, font).ceil();
            let item_w = MENUBAR_WIDGET_W + 6.0 + text_w + 16.0;
            let item_x = bounds.size.width - 14.0 - item_w;

            let highlight: Id = if dark {
                msg_send![color_cls, colorWithSRGBRed:1.0f64 green:1.0f64 blue:1.0f64 alpha:0.13f64]
            } else {
                msg_send![color_cls, colorWithSRGBRed:0.0f64 green:0.0f64 blue:0.0f64 alpha:0.08f64]
            };
            fill_rounded_rect(Rect::new(item_x, 3.0, item_w, 20.0), 4.0, highlight);

            // Tint & composite template mini-graph widget cleanly for dark/light menu bar
            if !widget_img.is_null() {
                let tint: Id = if dark {
                    msg_send![color_cls, whiteColor]
                } else {
                    msg_send![color_cls, blackColor]
                };
                draw_tinted_template_image(
                    widget_img,
                    Rect::new(item_x + 8.0, 5.0, MENUBAR_WIDGET_W, MENUBAR_WIDGET_H),
                    tint,
                );
            }

            let text_color: Id = if dark {
                msg_send![color_cls, whiteColor]
            } else {
                msg_send![color_cls, blackColor]
            };
            draw_text(
                bar_text,
                Rect::new(item_x + 8.0 + MENUBAR_WIDGET_W + 6.0, 5.5, text_w + 2.0, 15.0),
                font,
                text_color,
                TextAlign::Left,
            );
        }

        // 3. Rounded Native Menu Popover Container (`CARD_WIDTH` wide)
        let popover_x = (bounds.size.width - CARD_WIDTH) * 0.5;
        let popover_rect = Rect::new(popover_x, popover_top, CARD_WIDTH, popover_h);

        let menu_bg: Id = if dark {
            msg_send![color_cls, colorWithSRGBRed:0.155f64 green:0.158f64 blue:0.168f64 alpha:0.98f64]
        } else {
            msg_send![color_cls, colorWithSRGBRed:0.960f64 green:0.963f64 blue:0.972f64 alpha:0.98f64]
        };
        let (border_rgb, border_alpha) = if dark {
            (1.0f64, if high_contrast { 0.30f64 } else { 0.16f64 })
        } else {
            (0.0f64, if high_contrast { 0.24f64 } else { 0.14f64 })
        };
        let menu_border: Id = msg_send![
            color_cls,
            colorWithSRGBRed:border_rgb green:border_rgb blue:border_rgb alpha:border_alpha
        ];

        // Subtle outer drop shadow ring
        let shadow_col: Id = msg_send![color_cls, colorWithSRGBRed:0.0f64 green:0.0f64 blue:0.0f64 alpha:if dark { 0.34f64 } else { 0.12f64 }];
        fill_rounded_rect(
            Rect::new(
                popover_rect.x - 1.5,
                popover_rect.y + 2.0,
                popover_rect.w + 3.0,
                popover_rect.h + 2.0,
            ),
            12.0,
            shadow_col,
        );

        fill_and_stroke_rounded_rect(
            popover_rect,
            11.0,
            menu_bg,
            menu_border,
            if high_contrast { 1.1 } else { 0.75 },
        );
    });
}

/// Draws a template `NSImage` tinted with `tint_color` into `dest` rect.
unsafe fn draw_tinted_template_image(image: Id, dest: Rect, tint_color: Id) {
    unsafe {
        // Render into a temporary tinted NSImage copy using SourceAtop (compositing op = 5)
        // so both Dark Mode (white tint) and Light Mode (black tint) look identical to macOS NSStatusBarButton!
        let img_cls = Class::get("NSImage").expect("NSImage");
        let rep_cls = Class::get("NSBitmapImageRep").expect("NSBitmapImageRep");
        let gc_cls = Class::get("NSGraphicsContext").expect("NSGraphicsContext");
        let bp_cls = Class::get("NSBezierPath").expect("NSBezierPath");

        let scale = 2.0_f64;
        let pw = (dest.w * scale).round() as isize;
        let ph = (dest.h * scale).round() as isize;
        let color_space = ns_string_auto("NSCalibratedRGBColorSpace");

        let rep: Id = msg_send![rep_cls, alloc];
        let rep: Id = msg_send![
            rep,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>()
            pixelsWide: pw
            pixelsHigh: ph
            bitsPerSample: 8isize
            samplesPerPixel: 4isize
            hasAlpha: YES as BOOL
            isPlanar: NO as BOOL
            colorSpaceName: color_space
            bytesPerRow: 0isize
            bitsPerPixel: 0isize
        ];
        let rep: Id = msg_send![rep, autorelease];
        let size = NSSize {
            width: dest.w,
            height: dest.h,
        };
        let _: () = msg_send![rep, setSize: size];

        let ctx: Id = msg_send![gc_cls, graphicsContextWithBitmapImageRep: rep];
        if !ctx.is_null() {
            let _: () = msg_send![gc_cls, saveGraphicsState];
            let _: () = msg_send![gc_cls, setCurrentContext: ctx];

            let local = NSRect::new(0.0, 0.0, dest.w, dest.h);
            // NSCompositingOperationSourceOver = 2
            let _: () = msg_send![image, drawInRect:local fromRect:NSRect::new(0.0, 0.0, 0.0, 0.0) operation:2usize fraction:1.0f64];
            // NSCompositingOperationSourceAtop = 5 -> tints alpha pixels with tint_color!
            let _: () = msg_send![ctx, setCompositingOperation: 5usize];
            let _: () = msg_send![tint_color, setFill];
            let rect_path: Id = msg_send![bp_cls, bezierPathWithRect: local];
            let _: () = msg_send![rect_path, fill];

            let _: () = msg_send![ctx, flushGraphics];
            let _: () = msg_send![gc_cls, restoreGraphicsState];
        }

        let tinted: Id = msg_send![img_cls, alloc];
        let tinted: Id = msg_send![tinted, initWithSize: size];
        let tinted: Id = msg_send![tinted, autorelease];
        let _: () = msg_send![tinted, addRepresentation: rep];

        let dest_ns = NSRect::from_rect(dest);
        let _: () = msg_send![
            tinted,
            drawInRect: dest_ns
            fromRect: NSRect::new(0.0, 0.0, 0.0, 0.0)
            operation: 2usize
            fraction: 1.0f64
            respectFlipped: YES as BOOL
            hints: std::ptr::null_mut::<Object>()
        ];
    }
}

/// Renders an offscreen 2x Retina PNG preview of the full MacMon v2.0.0 graphical
/// dashboard (including the menu bar mini-graph strip and all visible cards) in
/// either Dark Aqua (`dark_mode = true`) or Light Aqua (`dark_mode = false`).
pub fn render_dashboard_preview_png(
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
        let cards = visible_cards(snapshot);
        let mut total_cards_h = 0.0_f64;
        for &kind in &cards {
            total_cards_h += card_height(kind, snapshot);
        }

        let bar_h = 26.0;
        let top_gap = 8.0;
        let popover_pad_y = 6.0;
        let side_margin = 14.0;
        let bottom_margin = 14.0;

        let popover_top = bar_h + top_gap;
        let popover_h = total_cards_h + popover_pad_y * 2.0;
        let canvas_w = CARD_WIDTH + side_margin * 2.0;
        let canvas_h = popover_top + popover_h + bottom_margin;

        // Resolve requested macOS appearance (Dark Aqua vs Light Aqua)
        let app_cls = Class::get("NSAppearance").ok_or("NSAppearance class missing")?;
        let appearance_name = if dark_mode {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        };
        let appearance: Id = msg_send![app_cls, appearanceNamed: appearance_name];
        if appearance.is_null() {
            return Err("failed to resolve NSAppearance".to_string());
        }

        let prev_appearance: Id = msg_send![app_cls, currentAppearance];
        let _: () = msg_send![app_cls, setCurrentAppearance: appearance];

        // Build container preview canvas view
        let canvas_cls = ensure_preview_canvas_class();
        let canvas: Id = msg_send![canvas_cls, alloc];
        let canvas_frame = NSRect::new(0.0, 0.0, canvas_w, canvas_h);
        let canvas: Id = msg_send![canvas, initWithFrame: canvas_frame];
        let canvas: Id = msg_send![canvas, autorelease];
        let _: () = msg_send![canvas, setAppearance: appearance];

        // Prepare menu bar preview strip text + mini-graph widget
        let temp_str = match snapshot.cpu_temp_c {
            Some(c) => format!(
                "{:.0}{}",
                snapshot.temp_scale.convert(c).round(),
                snapshot.temp_scale.symbol()
            ),
            None => format!("--{}", snapshot.temp_scale.symbol()),
        };
        let bar_text = format!(
            "{}  {:.0}%  {:.1}G",
            temp_str,
            snapshot.cpu_load_pct.round(),
            snapshot.memory.ram_used_gb
        );
        let widget_img = render_menubar_widget_image_with_contrast(
            &snapshot.history.cpu_load,
            snapshot.cpu_load_pct,
            snapshot.memory.ram_pct,
            snapshot.high_contrast_borders,
        );
        let _: Id = msg_send![widget_img, retain];

        {
            let obj = &mut *canvas;
            obj.set_ivar(IVAR_IS_DARK, if dark_mode { YES } else { NO });
            obj.set_ivar(IVAR_POPOVER_TOP, popover_top);
            obj.set_ivar(IVAR_POPOVER_H, popover_h);
            obj.set_ivar(
                IVAR_BAR_TEXT_PTR,
                Box::into_raw(Box::new(bar_text)) as *mut std::ffi::c_void,
            );
            obj.set_ivar(IVAR_WIDGET_IMG, widget_img);
            obj.set_ivar(
                IVAR_HIGH_CONTRAST,
                if snapshot.high_contrast_borders { YES } else { NO },
            );
        }

        // Add each visible custom NSView card as a subview stacked cleanly top-to-bottom
        let shared_state = Arc::new(Mutex::new(snapshot.clone()));
        let mut cursor_y = popover_top + popover_pad_y;
        for &kind in &cards {
            let h = card_height(kind, snapshot);
            let card_view = create_card_view(kind, Arc::clone(&shared_state));
            let frame = NSRect::new(side_margin, cursor_y, CARD_WIDTH, h);
            let _: () = msg_send![card_view, setFrame: frame];
            let _: () = msg_send![card_view, setAppearance: appearance];
            let _: () = msg_send![canvas, addSubview: card_view];
            cursor_y += h;
        }

        // Allocate explicit 2x Retina NSBitmapImageRep (`2 * canvas_w` x `2 * canvas_h` pixels)
        let scale = 2.0_f64;
        let pixels_w = (canvas_w * scale).ceil() as isize;
        let pixels_h = (canvas_h * scale).ceil() as isize;
        let rep_cls = Class::get("NSBitmapImageRep").ok_or("NSBitmapImageRep missing")?;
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
        if rep.is_null() {
            let _: () = msg_send![app_cls, setCurrentAppearance: prev_appearance];
            return Err("failed to allocate 2x NSBitmapImageRep".to_string());
        }
        let rep: Id = msg_send![rep, autorelease];
        let _: () = msg_send![rep, setSize: NSSize { width: canvas_w, height: canvas_h }];

        // Render entire view hierarchy into the 2x Retina bitmap rep
        let _: () = msg_send![canvas, cacheDisplayInRect:canvas_frame toBitmapImageRep:rep];

        // Restore previous appearance
        let _: () = msg_send![app_cls, setCurrentAppearance: prev_appearance];

        // Encode PNG bytes and write to disk
        let dict_cls = Class::get("NSDictionary").ok_or("NSDictionary missing")?;
        let empty_props: Id = msg_send![dict_cls, dictionary];
        let png_data: Id = msg_send![
            rep,
            representationUsingType: NS_BITMAP_IMAGE_FILE_TYPE_PNG
            properties: empty_props
        ];
        if png_data.is_null() {
            return Err("failed to encode PNG representation".to_string());
        }

        let len: usize = msg_send![png_data, length];
        let bytes_ptr: *const u8 = msg_send![png_data, bytes];
        if bytes_ptr.is_null() || len == 0 {
            return Err("encoded PNG buffer is empty".to_string());
        }
        let slice = std::slice::from_raw_parts(bytes_ptr, len);
        std::fs::write(out_path, slice)
            .map_err(|e| format!("failed to write PNG to {}: {e}", out_path.display()))
    })
}

/// Renders a standalone enlarged 2x Retina preview PNG of the menu bar mini-graph widget
/// (both dark and light menu bar swatches stacked).
#[allow(dead_code)]
pub fn render_menubar_widget_preview_png(
    cpu_history: &[f32],
    cpu_pct: f32,
    ram_pct: f32,
    out_path: &Path,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create output directory: {e}"))?;
        }
    }

    with_autorelease_pool(|| unsafe {
        let w = 160.0_f64;
        let h = 64.0_f64;
        let scale = 2.0_f64;

        let rep_cls = Class::get("NSBitmapImageRep").ok_or("NSBitmapImageRep missing")?;
        let rep: Id = msg_send![rep_cls, alloc];
        let color_space = ns_string_auto("NSCalibratedRGBColorSpace");
        let rep: Id = msg_send![
            rep,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>()
            pixelsWide: (w * scale) as isize
            pixelsHigh: (h * scale) as isize
            bitsPerSample: 8isize
            samplesPerPixel: 4isize
            hasAlpha: YES as BOOL
            isPlanar: NO as BOOL
            colorSpaceName: color_space
            bytesPerRow: 0isize
            bitsPerPixel: 0isize
        ];
        if rep.is_null() {
            return Err("failed to allocate bitmap rep".to_string());
        }
        let rep: Id = msg_send![rep, autorelease];
        let _: () = msg_send![rep, setSize: NSSize { width: w, height: h }];

        let gc_cls = Class::get("NSGraphicsContext").ok_or("NSGraphicsContext missing")?;
        let ctx: Id = msg_send![gc_cls, graphicsContextWithBitmapImageRep: rep];
        if ctx.is_null() {
            return Err("failed to create NSGraphicsContext".to_string());
        }

        let color_cls = Class::get("NSColor").ok_or("NSColor missing")?;
        let widget = render_menubar_widget_image(cpu_history, cpu_pct, ram_pct);

        let _: () = msg_send![gc_cls, saveGraphicsState];
        let _: () = msg_send![gc_cls, setCurrentContext: ctx];

        // Bottom half: Light menu bar swatch; Top half: Dark menu bar swatch
        let dark_bg: Id =
            msg_send![color_cls, colorWithSRGBRed:0.15f64 green:0.16f64 blue:0.18f64 alpha:1.0f64];
        let light_bg: Id =
            msg_send![color_cls, colorWithSRGBRed:0.95f64 green:0.96f64 blue:0.97f64 alpha:1.0f64];
        let white: Id = msg_send![color_cls, whiteColor];
        let black: Id = msg_send![color_cls, blackColor];

        fill_rounded_rect(Rect::new(0.0, 32.0, w, 32.0), 0.0, dark_bg);
        fill_rounded_rect(Rect::new(0.0, 0.0, w, 32.0), 0.0, light_bg);

        draw_tinted_template_image(
            widget,
            Rect::new(14.0, 40.0, MENUBAR_WIDGET_W, MENUBAR_WIDGET_H),
            white,
        );
        draw_tinted_template_image(
            widget,
            Rect::new(14.0, 8.0, MENUBAR_WIDGET_W, MENUBAR_WIDGET_H),
            black,
        );

        let font = ns_font(12.0, FONT_WEIGHT_MEDIUM, true);
        let label = format!("49°C  {:.0}%  9.6G", cpu_pct.round());
        draw_text(&label, Rect::new(50.0, 40.0, 104.0, 16.0), font, white, TextAlign::Left);
        draw_text(&label, Rect::new(50.0, 8.0, 104.0, 16.0), font, black, TextAlign::Left);

        let _: () = msg_send![ctx, flushGraphics];
        let _: () = msg_send![gc_cls, restoreGraphicsState];

        let dict_cls = Class::get("NSDictionary").ok_or("NSDictionary missing")?;
        let empty_props: Id = msg_send![dict_cls, dictionary];
        let png_data: Id = msg_send![
            rep,
            representationUsingType: NS_BITMAP_IMAGE_FILE_TYPE_PNG
            properties: empty_props
        ];
        if png_data.is_null() {
            return Err("PNG encoding failed".to_string());
        }
        let len: usize = msg_send![png_data, length];
        let bytes_ptr: *const u8 = msg_send![png_data, bytes];
        let slice = std::slice::from_raw_parts(bytes_ptr, len);
        std::fs::write(out_path, slice).map_err(|e| format!("failed to write PNG: {e}"))
    })
}
