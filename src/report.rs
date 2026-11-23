//! Self-contained interactive HTML5 + inline SVG diagnostic report exporter.
//!
//! Generates a single-file portable telemetry snapshot report (`MacMon-Report-*.html`)
//! with embedded Apple Silicon SoC die SVG diagram, inline history & 5-minute forecast
//! comparison vector charts, hardware/battery/process tables, and Dark/Light switcher.
//! Zero external URLs, CDNs, or extra Cargo crates required.

use crate::graphics::model::{
    format_mem_short, format_minutes_short, format_rate_compact, format_sleep_duration_compact,
    format_swap_mb, format_uptime, format_wakeups_compact, format_watts_compact,
    DashboardSnapshot,
};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// Escapes special HTML characters cleanly to prevent broken markup or injection.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn local_timestamp_parts() -> (String, String) {
    unsafe {
        let now: libc::time_t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return (
                "19700101-000000".to_string(),
                "1970-01-01 00:00:00".to_string(),
            );
        }
        let year = tm.tm_year + 1900;
        let mon = tm.tm_mon + 1;
        let day = tm.tm_mday;
        let hour = tm.tm_hour;
        let min = tm.tm_min;
        let sec = tm.tm_sec;
        (
            format!("{:04}{:02}{:02}-{:02}{:02}{:02}", year, mon, day, hour, min, sec),
            format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", year, mon, day, hour, min, sec),
        )
    }
}

/// Default report output path: `~/Desktop/MacMon-Report-YYYYMMDD-HHMMSS.html`,
/// falling back to `/tmp/MacMon-Report-YYYYMMDD-HHMMSS.html` if `$HOME/Desktop` is missing.
pub fn default_report_path() -> PathBuf {
    let (file_ts, _) = local_timestamp_parts();
    let filename = format!("MacMon-Report-{}.html", file_ts);
    if let Ok(home) = std::env::var("HOME") {
        let desktop = PathBuf::from(home).join("Desktop");
        if desktop.is_dir() {
            return desktop.join(filename);
        }
    }
    PathBuf::from("/tmp").join(filename)
}

/// Writes the rendered HTML report to `path`, creating parent directories if needed.
pub fn export_html_report(snapshot: &DashboardSnapshot, path: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create report directory: {e}"))?;
        }
    }
    let html = render_html_report(snapshot);
    fs::write(path, html).map_err(|e| format!("failed to write HTML report: {e}"))?;
    Ok(path.to_path_buf())
}

/// Opens the generated HTML report in the user's default browser without blocking.
pub fn open_in_browser(path: &Path) {
    let _ = std::process::Command::new("/usr/bin/open").arg(path).spawn();
}

fn series_min_max(series: &[&[f32]], floor_min: Option<f32>, min_span: f32) -> (f32, f32) {
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for s in series {
        for &v in *s {
            if v.is_finite() {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        let lo = floor_min.unwrap_or(0.0);
        return (lo, lo + min_span);
    }
    if let Some(floor) = floor_min {
        min_v = min_v.min(floor);
    }
    if max_v - min_v < min_span {
        let pad = (min_span - (max_v - min_v)) * 0.5;
        min_v = floor_min.map(|f| (min_v - pad).max(f)).unwrap_or(min_v - pad);
        max_v = min_v + min_span;
    } else {
        let span = max_v - min_v;
        max_v += span * 0.10;
        if floor_min.is_none() {
            min_v -= span * 0.08;
        }
    }
    (min_v, max_v)
}

fn map_svg_points(vals: &[f32], x0: f64, y0: f64, w: f64, h: f64, min_v: f32, max_v: f32) -> Vec<(f64, f64)> {
    if vals.is_empty() {
        return Vec::new();
    }
    let span = (max_v - min_v).max(1e-3);
    let n = vals.len();
    vals.iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .map(|(i, &v)| {
            let x = if n <= 1 {
                x0 + w
            } else {
                x0 + (i as f64 / (n - 1) as f64) * w
            };
            let norm = ((v - min_v) / span).clamp(0.0, 1.0) as f64;
            let y = y0 + h - norm * h;
            (x, y)
        })
        .collect()
}

fn pts_attr(pts: &[(f64, f64)]) -> String {
    let mut s = String::with_capacity(pts.len() * 14);
    for (i, (x, y)) in pts.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        let _ = write!(s, "{:.1},{:.1}", x, y);
    }
    s
}

fn render_svg_line_chart(
    title: &str,
    unit_suffix: &str,
    min_v: f32,
    max_v: f32,
    series: &[(&str, &str, &[f32], bool)], // (label, css_color, values, fill_area)
) -> String {
    let w = 440.0_f64;
    let h = 152.0_f64;
    let x0 = 42.0_f64;
    let y0 = 14.0_f64;
    let pw = w - x0 - 12.0;
    let ph = h - y0 - 20.0;
    let mid_v = (min_v + max_v) * 0.5;

    let mut out = String::new();
    let _ = write!(
        out,
        "<div class=\"chart-card\"><div class=\"chart-head\"><span class=\"chart-title\">{}</span><div class=\"legend\">",
        html_escape(title)
    );
    for (lbl, col, _, _) in series {
        let _ = write!(
            out,
            "<span class=\"leg-item\"><i style=\"background:{}\"></i>{}</span>",
            col,
            html_escape(lbl)
        );
    }
    let _ = write!(
        out,
        "</div></div><svg viewBox=\"0 0 {w} {h}\" class=\"svg-chart\" role=\"img\" aria-label=\"{title}\">",
        w = w,
        h = h,
        title = html_escape(title)
    );

    // Horizontal gridlines & labels
    for (frac, val) in [(0.0, max_v), (0.5, mid_v), (1.0, min_v)] {
        let gy = y0 + ph * frac;
        let dash = if (frac - 0.5).abs() < 0.01 {
            " stroke-dasharray=\"4 3\""
        } else {
            ""
        };
        let _ = write!(
            out,
            "<line x1=\"{x0}\" y1=\"{gy:.1}\" x2=\"{rx:.1}\" y2=\"{gy:.1}\" stroke=\"var(--grid)\" stroke-width=\"1\"{dash}/>\
             <text x=\"{lx:.1}\" y=\"{ty:.1}\" text-anchor=\"end\" fill=\"var(--muted)\" font-size=\"10\">{lbl}{unit}</text>",
            x0 = x0,
            gy = gy,
            rx = x0 + pw,
            dash = dash,
            lx = x0 - 6.0,
            ty = gy + 3.5,
            lbl = format!("{:.0}", val.round()),
            unit = html_escape(unit_suffix),
        );
    }

    for (_, col, vals, fill) in series {
        let pts = map_svg_points(vals, x0, y0, pw, ph, min_v, max_v);
        if pts.len() >= 2 {
            let pstr = pts_attr(&pts);
            if *fill {
                let first_x = pts[0].0;
                let last_x = pts[pts.len() - 1].0;
                let base_y = y0 + ph;
                let _ = write!(
                    out,
                    "<polygon points=\"{fx:.1},{by:.1} {pstr} {lx:.1},{by:.1}\" fill=\"{col}\" fill-opacity=\"0.14\"/>",
                    fx = first_x,
                    lx = last_x,
                    by = base_y,
                    pstr = pstr,
                    col = col
                );
            }
            let _ = write!(
                out,
                "<polyline points=\"{pstr}\" fill=\"none\" stroke=\"{col}\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
                pstr = pstr,
                col = col
            );
        }
    }

    out.push_str("</svg></div>");
    out
}

fn render_forecast_svg_chart(
    title: &str,
    unit_suffix: &str,
    series: &crate::graphics::model::ForecastTimelineSeries,
    scale: crate::graphics::model::TempScale,
    is_temp: bool,
    primary_col: &str,
    past_pred_col: &str,
    future_col: &str,
) -> String {
    let conv = |v: f32| -> f32 {
        if is_temp {
            scale.convert(v)
        } else {
            v
        }
    };
    let past_actual: Vec<f32> = series.past_actual.iter().copied().map(conv).collect();
    let past_pred_vals: Vec<f32> = series
        .past_predicted
        .iter()
        .flatten()
        .copied()
        .map(conv)
        .collect();
    let fut_pred: Vec<f32> = series.future_predicted.iter().copied().map(conv).collect();
    let fut_low: Vec<f32> = series.future_low.iter().copied().map(conv).collect();
    let fut_high: Vec<f32> = series.future_high.iter().copied().map(conv).collect();

    let (min_v, max_v) = if is_temp {
        series_min_max(
            &[&past_actual, &past_pred_vals, &fut_low, &fut_high],
            None,
            if matches!(scale, crate::graphics::model::TempScale::Fahrenheit) {
                32.0
            } else {
                18.0
            },
        )
    } else {
        (0.0, 100.0)
    };

    let w = 880.0_f64;
    let h = 166.0_f64;
    let x0 = 46.0_f64;
    let y0 = 16.0_f64;
    let pw = w - x0 - 16.0;
    let ph = h - y0 - 24.0;
    let now_x = x0 + pw * 0.5;
    let half_w = pw * 0.5;
    let span = (max_v - min_v).max(1e-3);

    let val_y = |v: f32| -> f64 {
        let norm = ((v - min_v) / span).clamp(0.0, 1.0) as f64;
        y0 + ph - norm * ph
    };

    let mut out = String::new();
    let _ = write!(
        out,
        "<div class=\"chart-card wide\"><div class=\"chart-head\"><span class=\"chart-title\">{}</span>\
         <div class=\"legend\">\
         <span class=\"leg-item\"><i style=\"background:{primary_col}\"></i>Actual</span>\
         <span class=\"leg-item\"><i style=\"background:{past_pred_col};border-top:2px dashed {past_pred_col}\"></i>Pred (Past)</span>\
         <span class=\"leg-item\"><i style=\"background:{future_col}\"></i>+5m Forecast &amp; Band</span>\
         </div></div><svg viewBox=\"0 0 {w} {h}\" class=\"svg-chart\">",
        html_escape(title)
    );

    let mid_v = (min_v + max_v) * 0.5;
    for (frac, val) in [(0.0, max_v), (0.5, mid_v), (1.0, min_v)] {
        let gy = y0 + ph * frac;
        let _ = write!(
            out,
            "<line x1=\"{x0}\" y1=\"{gy:.1}\" x2=\"{rx:.1}\" y2=\"{gy:.1}\" stroke=\"var(--grid)\" stroke-width=\"1\"/>\
             <text x=\"{lx:.1}\" y=\"{ty:.1}\" text-anchor=\"end\" fill=\"var(--muted)\" font-size=\"10\">{val:.0}{unit}</text>",
            rx = x0 + pw,
            lx = x0 - 6.0,
            ty = gy + 3.5,
            unit = html_escape(unit_suffix),
        );
    }

    // Center NOW line + labels
    let _ = write!(
        out,
        "<line x1=\"{now_x:.1}\" y1=\"{y0}\" x2=\"{now_x:.1}\" y2=\"{by:.1}\" stroke=\"var(--border-strong)\" stroke-width=\"1.2\" stroke-dasharray=\"4 3\"/>\
         <text x=\"{x0}\" y=\"{xy:.1}\" fill=\"var(--muted)\" font-size=\"10\">-5m</text>\
         <text x=\"{now_x:.1}\" y=\"{xy:.1}\" text-anchor=\"middle\" fill=\"var(--muted)\" font-size=\"10\" font-weight=\"600\">NOW</text>\
         <text x=\"{rx:.1}\" y=\"{xy:.1}\" text-anchor=\"end\" fill=\"var(--muted)\" font-size=\"10\">+5m</text>",
        by = y0 + ph,
        xy = y0 + ph + 15.0,
        rx = x0 + pw,
    );

    // Past Actual
    let n_past = past_actual.len();
    let past_pts = map_svg_points(&past_actual, x0, y0, half_w, ph, min_v, max_v);
    let anchor_y = past_pts.last().map(|p| p.1).unwrap_or_else(|| val_y(mid_v));
    if past_pts.len() >= 2 {
        let pstr = pts_attr(&past_pts);
        let _ = write!(
            out,
            "<polygon points=\"{fx:.1},{by:.1} {pstr} {lx:.1},{by:.1}\" fill=\"{primary_col}\" fill-opacity=\"0.14\"/>\
             <polyline points=\"{pstr}\" fill=\"none\" stroke=\"{primary_col}\" stroke-width=\"2.2\" stroke-linecap=\"round\"/>",
            fx = past_pts[0].0,
            lx = past_pts[past_pts.len() - 1].0,
            by = y0 + ph,
        );
    }

    // Past Predicted contiguous runs
    if n_past >= 2 {
        let mut run: Vec<(f64, f64)> = Vec::new();
        for (i, opt_v) in series.past_predicted.iter().enumerate() {
            if let Some(raw) = opt_v {
                let v = conv(*raw);
                if v.is_finite() {
                    let x = x0 + (i as f64 / (n_past - 1) as f64) * half_w;
                    run.push((x, val_y(v)));
                    continue;
                }
            }
            if run.len() >= 2 {
                let _ = write!(
                    out,
                    "<polyline points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.8\" stroke-dasharray=\"5 3\"/>",
                    pts_attr(&run),
                    past_pred_col
                );
            }
            run.clear();
        }
        if run.len() >= 2 {
            let _ = write!(
                out,
                "<polyline points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.8\" stroke-dasharray=\"5 3\"/>",
                pts_attr(&run),
                past_pred_col
            );
        }
    }

    // Future band + trajectory anchored at NOW
    let n_fut = fut_pred.len();
    if n_fut > 0 {
        let x_for = |j: usize| -> f64 { now_x + ((j + 1) as f64 / n_fut as f64) * half_w };
        let band_len = n_fut.min(fut_low.len()).min(fut_high.len());
        if band_len > 0 {
            let mut poly: Vec<(f64, f64)> = Vec::with_capacity(band_len * 2 + 2);
            poly.push((now_x, anchor_y));
            for j in 0..band_len {
                poly.push((x_for(j), val_y(fut_high[j])));
            }
            for j in (0..band_len).rev() {
                poly.push((x_for(j), val_y(fut_low[j])));
            }
            let _ = write!(
                out,
                "<polygon points=\"{}\" fill=\"{}\" fill-opacity=\"0.18\"/>",
                pts_attr(&poly),
                future_col
            );
        }

        let mut fpts = Vec::with_capacity(n_fut + 1);
        fpts.push((now_x, anchor_y));
        for (j, &fv) in fut_pred.iter().enumerate() {
            fpts.push((x_for(j), val_y(fv)));
        }
        let _ = write!(
            out,
            "<polyline points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"2.2\" stroke-dasharray=\"6 3 1.5 3\" stroke-linecap=\"round\"/>",
            pts_attr(&fpts),
            future_col
        );
        if let Some(&(ex, ey)) = fpts.last() {
            let _ = write!(
                out,
                "<circle cx=\"{ex:.1}\" cy=\"{ey:.1}\" r=\"3.5\" fill=\"{future_col}\"/>"
            );
        }
    }

    let _ = write!(
        out,
        "<circle cx=\"{now_x:.1}\" cy=\"{anchor_y:.1}\" r=\"3.8\" fill=\"{primary_col}\"/></svg></div>"
    );
    out
}

fn core_svg_color(load: f32, is_eff: bool) -> &'static str {
    if is_eff {
        if load >= 80.0 {
            "#10b981"
        } else {
            "#06b6d4"
        }
    } else if load >= 85.0 {
        "#f97316"
    } else if load >= 60.0 {
        "#6366f1"
    } else {
        "#3b82f6"
    }
}

fn render_silicon_die_svg(s: &DashboardSnapshot) -> String {
    let mut out = String::new();
    let e_cores: Vec<_> = s.cores.iter().filter(|c| c.is_efficiency()).collect();
    let p_cores: Vec<_> = s.cores.iter().filter(|c| !c.is_efficiency()).collect();

    out.push_str("<svg viewBox=\"0 0 760 220\" class=\"die-svg\" role=\"img\" aria-label=\"Apple Silicon SoC Die Floorplan\">");
    // Substrate frame
    out.push_str("<rect x=\"8\" y=\"8\" width=\"744\" height=\"204\" rx=\"14\" fill=\"var(--die-bg)\" stroke=\"var(--border-strong)\" stroke-width=\"1.5\"/>");

    // Left CPU complex (x: 20..418)
    // Top: P-Cores (y: 20..88)
    out.push_str("<rect x=\"20\" y=\"20\" width=\"398\" height=\"68\" rx=\"8\" fill=\"var(--panel-subtle)\" stroke=\"var(--border)\"/>");
    out.push_str("<text x=\"30\" y=\"35\" font-size=\"10\" font-weight=\"700\" fill=\"var(--muted)\">P-CORES</text>");
    if p_cores.is_empty() {
        let _ = write!(
            out,
            "<text x=\"219\" y=\"62\" text-anchor=\"middle\" font-size=\"13\" font-weight=\"700\" fill=\"var(--fg)\">CPU Total {:.0}%</text>",
            s.cpu_load_pct.clamp(0.0, 100.0)
        );
    } else {
        let cols = p_cores.len().max(1);
        let gap = 6.0;
        let tw = (378.0 - gap * (cols as f64 - 1.0)) / cols as f64;
        for (i, core) in p_cores.iter().enumerate() {
            let x = 30.0 + i as f64 * (tw + gap);
            let col = core_svg_color(core.load_pct, false);
            let fill_a = 0.14 + (core.load_pct.clamp(0.0, 100.0) / 100.0) * 0.34;
            let _ = write!(
                out,
                "<rect x=\"{x:.1}\" y=\"42\" width=\"{tw:.1}\" height=\"38\" rx=\"5\" fill=\"{col}\" fill-opacity=\"{fill_a:.2}\" stroke=\"{col}\" stroke-opacity=\"0.65\"/>\
                 <text x=\"{cx:.1}\" y=\"55\" text-anchor=\"middle\" font-size=\"10\" font-weight=\"700\" fill=\"var(--fg)\">{lbl}</text>\
                 <text x=\"{cx:.1}\" y=\"68\" text-anchor=\"middle\" font-size=\"10\" font-weight=\"600\" fill=\"var(--fg)\">{pct:.0}%</text>\
                 <text x=\"{cx:.1}\" y=\"77\" text-anchor=\"middle\" font-size=\"8.5\" fill=\"var(--muted)\">{freq}</text>",
                cx = x + tw * 0.5,
                lbl = html_escape(&core.label),
                pct = core.load_pct.clamp(0.0, 100.0).round(),
                freq = html_escape(&core.freq_ghz_short()),
            );
        }
    }

    // Bottom: E-Cores (y: 94..156)
    out.push_str("<rect x=\"20\" y=\"94\" width=\"398\" height=\"62\" rx=\"8\" fill=\"var(--panel-subtle)\" stroke=\"var(--border)\"/>");
    out.push_str("<text x=\"30\" y=\"109\" font-size=\"10\" font-weight=\"700\" fill=\"var(--muted)\">E-CORES</text>");
    if !e_cores.is_empty() {
        let cols = e_cores.len().max(1);
        let gap = 5.0;
        let tw = (378.0 - gap * (cols as f64 - 1.0)) / cols as f64;
        for (i, core) in e_cores.iter().enumerate() {
            let x = 30.0 + i as f64 * (tw + gap);
            let col = core_svg_color(core.load_pct, true);
            let fill_a = 0.14 + (core.load_pct.clamp(0.0, 100.0) / 100.0) * 0.34;
            let _ = write!(
                out,
                "<rect x=\"{x:.1}\" y=\"115\" width=\"{tw:.1}\" height=\"34\" rx=\"5\" fill=\"{col}\" fill-opacity=\"{fill_a:.2}\" stroke=\"{col}\" stroke-opacity=\"0.65\"/>\
                 <text x=\"{cx:.1}\" y=\"127\" text-anchor=\"middle\" font-size=\"9.5\" font-weight=\"700\" fill=\"var(--fg)\">{lbl}</text>\
                 <text x=\"{cx:.1}\" y=\"139\" text-anchor=\"middle\" font-size=\"9.5\" font-weight=\"600\" fill=\"var(--fg)\">{pct:.0}%</text>\
                 <text x=\"{cx:.1}\" y=\"147\" text-anchor=\"middle\" font-size=\"8\" fill=\"var(--muted)\">{freq}</text>",
                cx = x + tw * 0.5,
                lbl = html_escape(&core.label),
                pct = core.load_pct.clamp(0.0, 100.0).round(),
                freq = html_escape(&core.freq_ghz_short()),
            );
        }
    }

    // Right: GPU + ANE (x: 428..740)
    let gpu_fill_a = 0.12 + (s.gpu_load_pct.clamp(0.0, 100.0) / 100.0) * 0.30;
    let gpu_temp = s
        .gpu_temp_c
        .map(|t| format!(" • {}", s.temp_scale.format_temp(t)))
        .unwrap_or_default();
    let gpu_ghz = if s.gpu_freq_mhz > 0 {
        format!(" @ {:.1}G", s.gpu_freq_mhz as f64 / 1000.0)
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<rect x=\"428\" y=\"20\" width=\"312\" height=\"82\" rx=\"8\" fill=\"#a855f7\" fill-opacity=\"{gpu_fill_a:.2}\" stroke=\"#a855f7\" stroke-opacity=\"0.55\"/>\
         <text x=\"440\" y=\"38\" font-size=\"10\" font-weight=\"700\" fill=\"var(--muted)\">GPU CORES</text>\
         <text x=\"440\" y=\"63\" font-size=\"17\" font-weight=\"700\" fill=\"var(--fg)\">GPU {:.0}%{}</text>\
         <text x=\"440\" y=\"84\" font-size=\"11\" fill=\"var(--muted)\">{:.1}W{}</text>",
        s.gpu_load_pct.clamp(0.0, 100.0),
        html_escape(&gpu_ghz),
        s.activity.gpu_power_w,
        html_escape(&gpu_temp),
    );

    let ane_active = s.activity.ane_power_w > 0.05;
    let ane_a = if ane_active { 0.24 } else { 0.10 };
    let _ = write!(
        out,
        "<rect x=\"428\" y=\"108\" width=\"312\" height=\"48\" rx=\"8\" fill=\"#14b8a6\" fill-opacity=\"{ane_a:.2}\" stroke=\"#14b8a6\" stroke-opacity=\"0.50\"/>\
         <text x=\"440\" y=\"127\" font-size=\"10\" font-weight=\"700\" fill=\"var(--muted)\">NEURAL ENGINE (ANE)</text>\
         <text x=\"440\" y=\"145\" font-size=\"13\" font-weight=\"700\" fill=\"var(--fg)\">{:.1}W &bull; {}</text>",
        s.activity.ane_power_w,
        if ane_active { "Active" } else { "Idle" },
    );

    // Bottom: Unified Memory Fabric (y: 164..200)
    let ram_w = ((s.memory.ram_pct.clamp(0.0, 100.0) / 100.0) * 720.0) as f64;
    let pres = s
        .memory
        .pressure_pct
        .map(|p| format!(" • Pressure {}%", p))
        .unwrap_or_default();
    let _ = write!(
        out,
        "<rect x=\"20\" y=\"164\" width=\"720\" height=\"36\" rx=\"7\" fill=\"var(--panel-subtle)\" stroke=\"var(--border)\"/>\
         <rect x=\"20\" y=\"164\" width=\"{ram_w:.1}\" height=\"36\" rx=\"7\" fill=\"#3b82f6\" fill-opacity=\"0.20\"/>\
         <text x=\"32\" y=\"186\" font-size=\"12\" font-weight=\"700\" fill=\"var(--fg)\">UNIFIED MEMORY FABRIC: {:.1} / {:.1} GB ({:.0}%)</text>\
         <text x=\"728\" y=\"186\" text-anchor=\"end\" font-size=\"11\" fill=\"var(--muted)\">{:.1}W{}</text>",
        s.memory.ram_used_gb,
        s.memory.ram_total_gb,
        s.memory.ram_pct.clamp(0.0, 100.0),
        s.activity.ram_power_w,
        html_escape(&pres),
    );

    out.push_str("</svg>");
    out
}

/// Renders a complete, self-contained HTML5 + inline SVG diagnostic report.
pub fn render_html_report(snapshot: &DashboardSnapshot) -> String {
    let (_, display_ts) = local_timestamp_parts();
    let scale = snapshot.temp_scale;
    let model = snapshot.mac_model.as_deref().unwrap_or("Apple Mac");
    let uptime = snapshot
        .uptime_secs
        .map(format_uptime)
        .unwrap_or_else(|| "N/A".to_string());

    let workload = if snapshot.diagnostics.enabled && !snapshot.diagnostics.workload_label.is_empty()
    {
        snapshot.diagnostics.workload_label.clone()
    } else {
        "Active".to_string()
    };
    let eff = snapshot.diagnostics.efficiency_score;
    let headroom = snapshot
        .diagnostics
        .thermal_headroom_c
        .map(|h| format!("+{:.0}° headroom", scale.convert_delta(h)))
        .unwrap_or_else(|| "Headroom N/A".to_string());
    let risk_label = match snapshot.diagnostics.throttle_risk {
        2 => "Throttling Risk",
        1 => "Warm",
        _ => "Optimal",
    };

    let mut html = String::with_capacity(24_576);
    let _ = write!(
        html,
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>MacMon Diagnostic Report — {chip}</title>
<style>
:root {{
  --bg: #0f1117; --card: #171a23; --panel-subtle: rgba(255,255,255,0.04); --die-bg: rgba(255,255,255,0.03);
  --fg: #f3f4f6; --muted: #9ca3af; --border: rgba(255,255,255,0.12); --border-strong: rgba(255,255,255,0.26);
  --grid: rgba(255,255,255,0.09); --accent: #3b82f6;
}}
@media (prefers-color-scheme: light) {{
  :root:not([data-theme="dark"]) {{
    --bg: #eef2f7; --card: #ffffff; --panel-subtle: rgba(15,23,42,0.035); --die-bg: rgba(15,23,42,0.02);
    --fg: #0f172a; --muted: #475569; --border: rgba(15,23,42,0.12); --border-strong: rgba(15,23,42,0.26);
    --grid: rgba(15,23,42,0.09);
  }}
}}
:root[data-theme="light"] {{
  --bg: #eef2f7; --card: #ffffff; --panel-subtle: rgba(15,23,42,0.035); --die-bg: rgba(15,23,42,0.02);
  --fg: #0f172a; --muted: #475569; --border: rgba(15,23,42,0.12); --border-strong: rgba(15,23,42,0.26);
  --grid: rgba(15,23,42,0.09);
}}
* {{ box-sizing: border-box; }}
body {{ margin: 0; padding: 24px; font: 14px/1.45 -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif; background: var(--bg); color: var(--fg); }}
.wrap {{ max-width: 1080px; margin: 0 auto; display: flex; flex-direction: column; gap: 16px; }}
.hero, .section-card, .chart-card {{ background: var(--card); border: 1px solid var(--border); border-radius: 12px; padding: 16px; }}
.hero {{ display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 12px; }}
.hero h1 {{ margin: 0 0 4px 0; font-size: 20px; }}
.sub {{ color: var(--muted); font-size: 13px; }}
.badges {{ display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }}
.pill {{ padding: 4px 10px; border-radius: 999px; font-size: 12px; font-weight: 600; background: var(--panel-subtle); border: 1px solid var(--border-strong); }}
button.theme-btn {{ cursor: pointer; padding: 5px 11px; border-radius: 8px; border: 1px solid var(--border-strong); background: var(--panel-subtle); color: var(--fg); font: inherit; font-size: 12px; font-weight: 600; }}
.grid-2 {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(380px, 1fr)); gap: 14px; }}
.wide {{ grid-column: 1 / -1; }}
.chart-head {{ display: flex; justify-content: space-between; align-items: center; gap: 8px; margin-bottom: 8px; flex-wrap: wrap; }}
.chart-title, h2 {{ font-size: 13px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); font-weight: 700; margin: 0 0 10px 0; }}
.chart-head .chart-title {{ margin: 0; }}
.legend {{ display: flex; flex-wrap: wrap; gap: 10px; font-size: 11px; color: var(--muted); }}
.leg-item {{ display: inline-flex; align-items: center; gap: 5px; }}
.leg-item i {{ display: inline-block; width: 10px; height: 10px; border-radius: 3px; }}
svg {{ width: 100%; height: auto; display: block; }}
table {{ width: 100%; border-collapse: collapse; font-size: 13px; font-variant-numeric: tabular-nums; }}
th, td {{ text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--grid); }}
th {{ color: var(--muted); font-size: 11px; text-transform: uppercase; }}
.mem-bar {{ height: 12px; border-radius: 999px; background: var(--panel-subtle); overflow: hidden; display: flex; border: 1px solid var(--border); margin-bottom: 8px; }}
.mem-bar span {{ display: block; height: 100%; }}
</style>
</head>
<body>
<div class="wrap">
<div class="hero">
  <div>
    <h1>&#63743; {chip} — Diagnostic Telemetry Report</h1>
    <div class="sub">{model} &bull; Uptime {uptime} &bull; Generated {ts} &bull; MacMon v{ver}</div>
  </div>
  <div class="badges">
    <span class="pill">Workload: {workload}</span>
    <span class="pill">EFF {eff}/100</span>
    <span class="pill">{headroom} ({risk})</span>
    <button class="theme-btn" id="themeBtn" type="button">Toggle Theme</button>
  </div>
</div>
"#,
        chip = html_escape(&snapshot.chip_name),
        model = html_escape(model),
        uptime = html_escape(&uptime),
        ts = html_escape(&display_ts),
        ver = html_escape(&snapshot.app_version),
        workload = html_escape(&workload),
        eff = eff,
        headroom = html_escape(&headroom),
        risk = html_escape(risk_label),
    );

    // 2. Inline SoC Die Floorplan SVG
    html.push_str("<div class=\"section-card\"><h2>Apple Silicon SoC Die Floorplan</h2>");
    html.push_str(&render_silicon_die_svg(snapshot));
    html.push_str("</div>");

    // 3. Inline SVG Charts Grid
    html.push_str("<div class=\"grid-2\">");
    let h = &snapshot.history;
    html.push_str(&render_svg_line_chart(
        "CPU & GPU Load History",
        "%",
        0.0,
        100.0,
        &[
            ("P-Core", "#3b82f6", if h.p_core_load.is_empty() { &h.cpu_load } else { &h.p_core_load }, true),
            ("E-Core", "#06b6d4", &h.e_core_load, true),
            ("GPU", "#a855f7", &h.gpu_load, false),
        ],
    ));

    let cpu_t: Vec<f32> = h.cpu_temp_c.iter().copied().map(|v| scale.convert(v)).collect();
    let gpu_t: Vec<f32> = h.gpu_temp_c.iter().copied().map(|v| scale.convert(v)).collect();
    let (tmin, tmax) = series_min_max(&[&cpu_t, &gpu_t], None, 20.0);
    html.push_str(&render_svg_line_chart(
        "Temperature History",
        "°",
        tmin,
        tmax,
        &[
            ("CPU", "#f97316", &cpu_t, true),
            ("GPU", "#a855f7", &gpu_t, false),
        ],
    ));

    html.push_str(&render_svg_line_chart(
        "Memory & Pressure History",
        "%",
        0.0,
        100.0,
        &[
            ("RAM %", "#3b82f6", &h.ram_pct, true),
            ("Pressure", "#10b981", &h.memory_pressure, false),
        ],
    ));

    let (_, pmax) = series_min_max(&[&h.soc_power_w], Some(0.0), 8.0);
    html.push_str(&render_svg_line_chart(
        "SoC Power History",
        "W",
        0.0,
        pmax,
        &[("SoC Power", "#f59e0b", &h.soc_power_w, true)],
    ));

    if snapshot.forecast.enabled {
        html.push_str(&render_forecast_svg_chart(
            &format!(
                "5-Minute CPU Load Forecast vs Actual ({}, MAE {})",
                snapshot.forecast.algorithm_name,
                snapshot
                    .forecast
                    .cpu_load
                    .mae
                    .map(|m| format!("{:.1}%", m))
                    .unwrap_or_else(|| "calibrating".to_string())
            ),
            "%",
            &snapshot.forecast.cpu_timeline,
            scale,
            false,
            "#3b82f6",
            "#06b6d4",
            "#6366f1",
        ));

        if snapshot.forecast.cpu_temp_c.is_some()
            || !snapshot.forecast.temp_timeline.past_actual.is_empty()
        {
            html.push_str(&render_forecast_svg_chart(
                &format!(
                    "5-Minute CPU Temp Forecast vs Actual ({})",
                    snapshot.forecast.algorithm_name
                ),
                "°",
                &snapshot.forecast.temp_timeline,
                scale,
                true,
                "#f97316",
                "#a855f7",
                "#eab308",
            ));
        }
    }
    html.push_str("</div>");

    // 4. Segmented Memory + Per-Core + Thermals + Power/Battery + Processes + Radar Log
    let mem = &snapshot.memory;
    let tot = mem.ram_total_gb.max(0.01);
    let wired_pct = (mem.wired_gb / tot * 100.0).clamp(0.0, 100.0);
    let act_pct = (mem.active_gb / tot * 100.0).clamp(0.0, 100.0);
    let comp_pct = (mem.compressed_gb / tot * 100.0).clamp(0.0, 100.0);
    let _ = write!(
        html,
        "<div class=\"section-card\"><h2>Memory &amp; VM Breakdown</h2>\
         <div class=\"mem-bar\">\
         <span style=\"width:{wired_pct:.1}%;background:#f97316\"></span>\
         <span style=\"width:{act_pct:.1}%;background:#3b82f6\"></span>\
         <span style=\"width:{comp_pct:.1}%;background:#a855f7\"></span>\
         </div>\
         <div class=\"sub\">Used: {used:.2} / {tot:.2} GB ({pct:.0}%) &bull; Wired {w:.2}G &bull; Active {a:.2}G &bull; Compressed {c:.2}G &bull; Free {f:.2}G &bull; Swap {sw_u} / {sw_t}</div>\
         </div>",
        used = mem.ram_used_gb,
        tot = mem.ram_total_gb,
        pct = mem.ram_pct,
        w = mem.wired_gb,
        a = mem.active_gb,
        c = mem.compressed_gb,
        f = mem.free_gb,
        sw_u = format_swap_mb(mem.swap_used_mb),
        sw_t = format_swap_mb(mem.swap_total_mb),
    );

    html.push_str("<div class=\"grid-2\">");
    // Per-core table
    html.push_str("<div class=\"section-card\"><h2>Per-Core Telemetry</h2><table><thead><tr><th>Core</th><th>Tier</th><th>Load</th><th>Clock</th></tr></thead><tbody>");
    if snapshot.cores.is_empty() {
        let _ = write!(
            html,
            "<tr><td>All</td><td>CPU</td><td>{:.1}%</td><td>--</td></tr>",
            snapshot.cpu_load_pct
        );
    } else {
        for c in &snapshot.cores {
            let _ = write!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{:.1}%</td><td>{}</td></tr>",
                html_escape(&c.label),
                html_escape(&c.tier),
                c.load_pct,
                html_escape(&c.freq_ghz_short())
            );
        }
    }
    html.push_str("</tbody></table></div>");

    // Thermals table
    html.push_str("<div class=\"section-card\"><h2>Thermal Sensors</h2><table><thead><tr><th>Sensor</th><th>Temp</th></tr></thead><tbody>");
    for s in &snapshot.sensors {
        let _ = write!(
            html,
            "<tr><td>{}</td><td>{}</td></tr>",
            html_escape(&s.name),
            html_escape(&scale.format_temp(s.temp_c))
        );
    }
    if snapshot.sensors.is_empty() {
        html.push_str("<tr><td colspan=\"2\">No detailed sensors reported</td></tr>");
    }
    html.push_str("</tbody></table></div>");

    // Power Rails & Battery Health
    let act = &snapshot.activity;
    html.push_str("<div class=\"section-card\"><h2>Power Rails, Battery &amp; I/O</h2><table><thead><tr><th>Metric</th><th>Value</th></tr></thead><tbody>");
    let _ = write!(
        html,
        "<tr><td>SoC / Sys Power</td><td>{:.2} W / {:.2} W</td></tr>\
         <tr><td>CPU / GPU / ANE / RAM</td><td>{:.2} W / {:.2} W / {:.2} W / {:.2} W</td></tr>\
         <tr><td>Disk I/O</td><td>R {} &bull; W {}</td></tr>\
         <tr><td>Network</td><td>&darr; {} &bull; &uarr; {}</td></tr>",
        act.soc_power_w,
        act.sys_power_w,
        act.cpu_power_w,
        act.gpu_power_w,
        act.ane_power_w,
        act.ram_power_w,
        html_escape(&format_rate_compact(act.disk_read_bps)),
        html_escape(&format_rate_compact(act.disk_write_bps)),
        html_escape(&format_rate_compact(act.net_in_bps)),
        html_escape(&format_rate_compact(act.net_out_bps)),
    );
    if let Some(pct) = act.battery_percent {
        let st = if act.battery_charging {
            "Charging"
        } else if act.battery_plugged {
            "Plugged"
        } else {
            "On Battery"
        };
        let _ = write!(html, "<tr><td>Battery</td><td>{}% ({})</td></tr>", pct, st);
        if let Some(ref bd) = act.battery_details {
            let mut parts = Vec::new();
            if let Some(hp) = bd.health_pct {
                parts.push(format!("Health {:.1}%", hp));
            }
            if let Some(cyc) = bd.cycle_count {
                parts.push(format!("Cycles {}", cyc));
            }
            if let Some(ad) = bd.adapter_watts {
                parts.push(format!("{}W PD", ad));
            }
            if let Some(nw) = bd.net_power_w {
                parts.push(format!("Net {:+.1}W", nw));
            }
            if act.battery_charging {
                if let Some(m) = bd.time_to_full_mins {
                    parts.push(format!("{} to full", format_minutes_short(m)));
                }
            } else if !act.battery_plugged {
                if let Some(m) = bd.time_to_empty_mins {
                    parts.push(format!("{} left", format_minutes_short(m)));
                }
            }
            if !parts.is_empty() {
                let _ = write!(
                    html,
                    "<tr><td>Battery Health &amp; PD</td><td>{}</td></tr>",
                    html_escape(&parts.join(" • "))
                );
            }
        }
    }
    html.push_str("</tbody></table></div>");

    // Top Processes & Radar Event Log
    html.push_str("<div class=\"section-card\"><h2>Top Processes &amp; Anomaly Radar</h2><table><thead><tr><th>Top CPU Process</th><th>CPU %</th><th>RAM</th></tr></thead><tbody>");
    for p in &snapshot.top_cpu_processes {
        let _ = write!(
            html,
            "<tr><td>{}</td><td>{:.1}%</td><td>{}</td></tr>",
            html_escape(&p.name),
            p.cpu_pct,
            html_escape(&format_mem_short(p.mem_bytes))
        );
    }
    html.push_str("</tbody></table><h2 style=\"margin-top:14px\">Z-Score Anomaly Radar Log</h2><table><thead><tr><th>Event</th><th>Detail</th><th>Age</th></tr></thead><tbody>");
    if snapshot.diagnostics.anomalies.is_empty() {
        html.push_str("<tr><td colspan=\"3\">All Nominal — 0 active anomalies detected</td></tr>");
    } else {
        for a in &snapshot.diagnostics.anomalies {
            let _ = write!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}s ago</td></tr>",
                html_escape(&a.label),
                html_escape(&a.detail),
                a.age_secs
            );
        }
    }
    html.push_str("</tbody></table></div></div>");

    // 5. Battery Vampires, Wakeups & Overnight Sleep Drain
    let vmp = &snapshot.vampire;
    html.push_str("<div class=\"section-card\"><h2>Battery Vampires, Wakeups &amp; Sleep Drain</h2>");
    html.push_str("<div class=\"badges\" style=\"margin-bottom:10px\">");
    let _ = write!(
        html,
        "<span class=\"pill\">Pkg Wakeups: {}/s &bull; Intr: {}/s</span>\
         <span class=\"pill\">Sleep Blockers: {}</span>",
        vmp.total_pkg_wakeups_per_sec.round().max(0.0) as u32,
        vmp.total_intr_wakeups_per_sec.round().max(0.0) as u32,
        vmp.sleep_blockers.len(),
    );
    if let Some(ref ls) = vmp.last_sleep {
        let dur = format_sleep_duration_compact(ls.duration_secs);
        let drain_part = match (ls.drain_pct, ls.drain_pct_per_hr) {
            (Some(dp), Some(rate)) => format!(" &bull; -{}% ({:.1}%/h)", dp, rate),
            (Some(dp), None) => format!(" &bull; -{}%", dp),
            _ => String::new(),
        };
        let _ = write!(
            html,
            "<span class=\"pill\">Last Sleep: {dur}{drain_part} &bull; Wake: {wake}</span>",
            dur = html_escape(&dur),
            wake = html_escape(&ls.wake_reason),
        );
    }
    if let (Some(dw), Some(sc)) = (vmp.dark_wake_count, vmp.sleep_count) {
        let _ = write!(
            html,
            "<span class=\"pill\">Dark Wakes: {} &bull; Sleeps: {}</span>",
            dw, sc
        );
    }
    html.push_str("</div>");

    html.push_str("<table><thead><tr><th>Process</th><th>PID</th><th>Impact</th><th>CPU %</th><th>Pkg Wk/s</th><th>Intr Wk/s</th><th>Est. Power</th><th>Status</th></tr></thead><tbody>");
    if vmp.top_vampires.is_empty() {
        html.push_str("<tr><td colspan=\"8\">No battery vampire samples recorded</td></tr>");
    } else {
        for v in &vmp.top_vampires {
            let _ = write!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{:.1}</td><td>{:.1}%</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&v.name),
                v.pid,
                v.energy_impact,
                v.cpu_pct,
                html_escape(&format_wakeups_compact(v.pkg_wakeups_per_sec)),
                html_escape(&format_wakeups_compact(v.intr_wakeups_per_sec)),
                html_escape(&format_watts_compact(v.est_watts)),
                html_escape(&v.tag_label),
            );
        }
    }
    html.push_str("</tbody></table><h2 style=\"margin-top:14px\">Active Sleep Blockers (IOKit Assertions)</h2><table><thead><tr><th>Process</th><th>PID</th><th>Scope</th><th>Assertion Reason</th></tr></thead><tbody>");
    if vmp.sleep_blockers.is_empty() {
        html.push_str("<tr><td colspan=\"4\">Sleep Allowed — 0 active power assertions</td></tr>");
    } else {
        for b in &vmp.sleep_blockers {
            let _ = write!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&b.name),
                b.pid,
                html_escape(&b.scope),
                html_escape(&b.reason),
            );
        }
    }
    html.push_str("</tbody></table></div>");

    html.push_str(
        r#"</div>
<script>
(function() {
  var root = document.documentElement;
  var btn = document.getElementById('themeBtn');
  if (!btn) return;
  btn.addEventListener('click', function() {
    var cur = root.getAttribute('data-theme');
    if (cur === 'light') root.setAttribute('data-theme', 'dark');
    else if (cur === 'dark') root.setAttribute('data-theme', 'light');
    else {
      var sysLight = window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches;
      root.setAttribute('data-theme', sysLight ? 'dark' : 'light');
    }
  });
})();
</script>
</body>
</html>
"#,
    );
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_html_escape_prevents_markup_breakout() {
        assert_eq!(
            html_escape("<script>\"alert\" & 'x'</script>"),
            "&lt;script&gt;&quot;alert&quot; &amp; &#39;x&#39;&lt;/script&gt;"
        );
    }

    #[test]
    fn test_render_self_contained_html_report_contents() {
        let snap = DashboardSnapshot::sample_apple_m4_experimental();
        let html = render_html_report(&snap);

        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("Apple M4"));
        assert!(html.contains("Apple Silicon SoC Die Floorplan"));
        assert!(html.contains("<svg"));
        assert!(html.contains("5-Minute CPU Load Forecast vs Actual"));
        assert!(html.contains("Battery Vampires, Wakeups &amp; Sleep Drain"));
        assert!(html.contains("Wakeup Storm"));
        assert!(html.contains("Chromium Helper"));
        assert!(html.contains("CPU Spike"));
        assert!(html.contains("ollama"));
        assert!(
            !html.contains("http://") && !html.contains("https://"),
            "report must remain 100% self-contained with zero external URLs"
        );
    }

    #[test]
    fn test_export_html_report_writes_valid_file() {
        let snap = DashboardSnapshot::sample_apple_m4_experimental();
        let dir = std::env::temp_dir().join("macmon_report_unit_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("test_report.html");

        let written = export_html_report(&snap, &path).expect("export HTML report");
        assert_eq!(written, path);
        let body = fs::read_to_string(&written).expect("read written HTML report");
        assert!(body.contains("<!DOCTYPE html>"));
        assert!(body.contains("Diagnostic Telemetry Report"));
        let _ = fs::remove_dir_all(&dir);
    }
}
