//! Pure, unit-tested chart normalization, segmented bar, per-core grid,
//! thermal color stop, and dynamic card height layout math.

use super::model::{
    CardKind, CoreSample, DashboardSnapshot, ForecastTimelineSeries, MemorySnapshot,
};

/// Fixed logical width of every dropdown card `NSView` in points.
pub const CARD_WIDTH: f64 = 336.0;

/// Outer horizontal card margin (each side) in points.
pub const CARD_OUTER_X: f64 = 10.0;

/// Outer vertical card margin (top and bottom) in points.
pub const CARD_OUTER_Y: f64 = 3.0;

/// Inner card width (`336 - 2 * 10 = 316`).
pub const CARD_BOX_W: f64 = CARD_WIDTH - CARD_OUTER_X * 2.0;

/// Inner horizontal padding inside a card box.
pub const CARD_PAD_X: f64 = 10.0;

/// Inner vertical padding inside a card box.
pub const CARD_PAD_Y: f64 = 8.0;

/// Usable content width inside a card (`316 - 2 * 10 = 296`).
pub const CONTENT_W: f64 = CARD_BOX_W - CARD_PAD_X * 2.0;

/// Content left X coordinate (`10 + 10 = 20`).
pub const CONTENT_X: f64 = CARD_OUTER_X + CARD_PAD_X;

/// Maximum number of sensor cells displayed in the Thermal card grid.
pub const MAX_DISPLAYED_SENSORS: usize = 10;

/// Pure 2D point in flipped top-down view coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// Pure 2D rectangle in flipped top-down view coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }
}

/// Y-axis value bounds for chart normalization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartRange {
    pub min: f32,
    pub max: f32,
}

impl ChartRange {
    pub const PERCENT: Self = Self {
        min: 0.0,
        max: 100.0,
    };

    pub fn new(min: f32, max: f32) -> Self {
        if !min.is_finite() || !max.is_finite() || max <= min {
            Self {
                min: 0.0,
                max: 1.0,
            }
        } else {
            Self { min, max }
        }
    }

    pub fn mid(self) -> f32 {
        (self.min + self.max) * 0.5
    }
}

/// Computes an auto-scaled chart range across one or more series with nice headroom.
pub fn compute_auto_range(
    series: &[&[f32]],
    fixed_min: Option<f32>,
    min_max_ceiling: f32,
    headroom: f32,
) -> ChartRange {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;

    for s in series {
        for &v in *s {
            if v.is_finite() {
                if v < lo {
                    lo = v;
                }
                if v > hi {
                    hi = v;
                }
            }
        }
    }

    if !lo.is_finite() || !hi.is_finite() {
        let min_v = fixed_min.unwrap_or(0.0);
        return ChartRange::new(min_v, min_max_ceiling.max(min_v + 1.0));
    }

    let min_v = match fixed_min {
        Some(m) => m,
        None => (lo - (hi - lo).max(5.0) * 0.15).floor(),
    };
    let scaled_hi = (hi * headroom).max(min_max_ceiling).max(min_v + 1.0);
    ChartRange::new(min_v, scaled_hi)
}

/// Auto-scaled temperature range in °C with rounded 5°C steps and clean headroom.
pub fn compute_temp_range(cpu_series: &[f32], gpu_series: &[f32]) -> ChartRange {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;

    for s in [cpu_series, gpu_series] {
        for &v in s {
            if v.is_finite() && v > 0.0 {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
    }

    if !lo.is_finite() || !hi.is_finite() {
        return ChartRange {
            min: 30.0,
            max: 90.0,
        };
    }

    let min_step = (((lo - 6.0) / 5.0).floor() * 5.0).clamp(20.0, 50.0);
    let max_step = (((hi + 8.0) / 5.0).ceil() * 5.0).clamp(min_step + 25.0, 110.0);
    ChartRange {
        min: min_step,
        max: max_step,
    }
}

/// Auto-scaled temperature range in °C across past actual, past predicted, and future corridor.
pub fn compute_forecast_temp_range(series: &ForecastTimelineSeries) -> ChartRange {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;

    let mut consider = |v: f32| {
        if v.is_finite() && v > 0.0 {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    };

    for &v in &series.past_actual {
        consider(v);
    }
    for &opt in &series.past_predicted {
        if let Some(v) = opt {
            consider(v);
        }
    }
    for &v in &series.future_predicted {
        consider(v);
    }
    for &v in &series.future_low {
        consider(v);
    }
    for &v in &series.future_high {
        consider(v);
    }

    if !lo.is_finite() || !hi.is_finite() {
        return ChartRange {
            min: 30.0,
            max: 90.0,
        };
    }

    let min_step = (((lo - 4.0) / 5.0).floor() * 5.0).clamp(15.0, 60.0);
    let max_step = (((hi + 5.0) / 5.0).ceil() * 5.0).clamp(min_step + 20.0, 115.0);
    ChartRange {
        min: min_step,
        max: max_step,
    }
}

/// Auto-scaled power range in Watts (`[0 .. max(10, peak * 1.15)]`).
pub fn compute_power_range(series: &[f32]) -> ChartRange {
    compute_auto_range(&[series], Some(0.0), 10.0, 1.15)
}

/// Auto-scaled throughput range in bytes/sec (`[0 .. max(1024, peak * 1.15)]`).
pub fn compute_rate_range(primary: &[f32], secondary: &[f32]) -> ChartRange {
    compute_auto_range(&[primary, secondary], Some(0.0), 1024.0, 1.15)
}

/// Normalizes a chronological history slice (`oldest..newest`) to `(x, y)` coordinates
/// inside `plot_rect` (flipped coordinates: `plot_rect.y` is `range.max`, `plot_rect.bottom()` is `range.min`).
///
/// Handles empty, single-point, NaN/Inf, and out-of-range inputs safely.
pub fn normalize_series(samples: &[f32], plot_rect: Rect, range: ChartRange) -> Vec<Point> {
    if samples.is_empty() || plot_rect.w <= 0.0 || plot_rect.h <= 0.0 {
        return Vec::new();
    }

    let span = (range.max - range.min).max(1e-6);

    if samples.len() == 1 {
        let v = if samples[0].is_finite() {
            samples[0]
        } else {
            range.min
        };
        let norm = ((v - range.min) / span).clamp(0.0, 1.0) as f64;
        let y = plot_rect.y + (1.0 - norm) * plot_rect.h;
        return vec![
            Point { x: plot_rect.x, y },
            Point {
                x: plot_rect.right(),
                y,
            },
        ];
    }

    let denom = (samples.len() - 1) as f64;
    samples
        .iter()
        .enumerate()
        .map(|(i, &raw)| {
            let v = if raw.is_finite() { raw } else { range.min };
            let norm = ((v - range.min) / span).clamp(0.0, 1.0) as f64;
            let x = plot_rect.x + (i as f64 / denom) * plot_rect.w;
            let y = plot_rect.y + (1.0 - norm) * plot_rect.h;
            Point { x, y }
        })
        .collect()
}

/// Pixel widths of the 4 segmented RAM bar slices summing cleanly to `total_width`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemorySegments {
    pub wired_w: f64,
    pub active_w: f64,
    pub compressed_w: f64,
    pub free_w: f64,
}

impl MemorySegments {
    pub fn total(self) -> f64 {
        self.wired_w + self.active_w + self.compressed_w + self.free_w
    }
}

/// Computes segmented RAM bar widths (Wired, Active, Compressed, Free) summing
/// cleanly to `total_width` with zero NaN, negative values, or overflow.
pub fn compute_memory_segments(mem: &MemorySnapshot, total_width: f64) -> MemorySegments {
    if !total_width.is_finite() || total_width <= 0.0 {
        return MemorySegments {
            wired_w: 0.0,
            active_w: 0.0,
            compressed_w: 0.0,
            free_w: 0.0,
        };
    }

    let sanitize = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let wired = sanitize(mem.wired_gb);
    let active = sanitize(mem.active_gb);
    let compressed = sanitize(mem.compressed_gb);
    let free = sanitize(mem.free_gb);

    let vm_sum = wired + active + compressed + free;
    let total = sanitize(mem.ram_total_gb);

    if vm_sum > 0.0 {
        let denom = vm_sum.max(total);
        let w_w = (wired / denom) * total_width;
        let a_w = (active / denom) * total_width;
        let c_w = (compressed / denom) * total_width;
        let used = (w_w + a_w + c_w).min(total_width);
        let f_w = (total_width - used).max(0.0);
        return MemorySegments {
            wired_w: w_w.min(total_width),
            active_w: a_w.min((total_width - w_w).max(0.0)),
            compressed_w: c_w.min((total_width - w_w - a_w).max(0.0)),
            free_w: f_w,
        };
    }

    // Fallback when VM breakdown isn't populated: use overall RAM % as Active.
    let ratio = if total > 0.0 {
        (sanitize(mem.ram_used_gb) / total).clamp(0.0, 1.0)
    } else if mem.ram_pct.is_finite() {
        (mem.ram_pct as f64 / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let active_w = ratio * total_width;
    MemorySegments {
        wired_w: 0.0,
        active_w,
        compressed_w: 0.0,
        free_w: (total_width - active_w).max(0.0),
    }
}

/// Layout geometry for a single per-core vertical bar column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreBarRect {
    pub index: usize,
    pub column_rect: Rect,
    pub pct_label_rect: Rect,
    pub bar_track_rect: Rect,
    pub name_label_rect: Rect,
    pub freq_label_rect: Rect,
    pub is_efficiency: bool,
}

/// Single row height for per-core bar clusters.
pub const CORE_ROW_HEIGHT: f64 = 52.0;
pub const CORE_ROW_GAP: f64 = 6.0;

/// Computes responsive per-core vertical bar column rects for arbitrary core counts.
///
/// - `<= 12` cores (e.g. Apple M4 6E + 4P = 10 cores): crisp single row.
/// - `> 12` cores (e.g. 16 or 24 cores on Pro/Max/Ultra): balanced multi-row grid (max 12 per row).
///
/// Returns `(column_rects, total_block_height)`.
pub fn compute_core_bar_layout(
    cores: &[CoreSample],
    origin_x: f64,
    origin_y: f64,
    available_width: f64,
) -> (Vec<CoreBarRect>, f64) {
    let count = cores.len();
    if count == 0 || available_width <= 0.0 {
        return (Vec::new(), 0.0);
    }

    let rows = if count <= 12 {
        1
    } else {
        count.div_ceil(12)
    };
    let cols_per_row = count.div_ceil(rows);
    let col_gap = if cols_per_row <= 10 { 4.0 } else { 3.0 };

    // Extra visual cluster separator gap when single row has both E and P clusters
    let cluster_split_idx = if rows == 1 {
        let mut split = None;
        for i in 1..count {
            if cores[i - 1].is_efficiency() != cores[i].is_efficiency() {
                split = Some(i);
                break;
            }
        }
        split
    } else {
        None
    };
    let extra_cluster_gap = if cluster_split_idx.is_some() { 5.0 } else { 0.0 };

    let total_gaps = col_gap * (cols_per_row.saturating_sub(1) as f64) + extra_cluster_gap;
    let col_w = ((available_width - total_gaps) / cols_per_row as f64).max(12.0);
    let bar_w = (col_w * 0.48).clamp(8.0, 14.0);

    let mut out = Vec::with_capacity(count);
    for (idx, core) in cores.iter().enumerate() {
        let row = idx / cols_per_row;
        let col = idx % cols_per_row;
        let cluster_shift = match cluster_split_idx {
            Some(split) if row == 0 && col >= split => extra_cluster_gap,
            _ => 0.0,
        };
        let cx = origin_x + col as f64 * (col_w + col_gap) + cluster_shift;
        let cy = origin_y + row as f64 * (CORE_ROW_HEIGHT + CORE_ROW_GAP);

        let column_rect = Rect::new(cx, cy, col_w, CORE_ROW_HEIGHT);
        let pct_label_rect = Rect::new(cx, cy, col_w, 10.0);
        let bar_x = cx + (col_w - bar_w) * 0.5;
        let bar_track_rect = Rect::new(bar_x, cy + 12.0, bar_w, 20.0);
        let name_label_rect = Rect::new(cx, cy + 33.5, col_w, 10.0);
        let freq_label_rect = Rect::new(cx, cy + 43.0, col_w, 9.0);

        out.push(CoreBarRect {
            index: idx,
            column_rect,
            pct_label_rect,
            bar_track_rect,
            name_label_rect,
            freq_label_rect,
            is_efficiency: core.is_efficiency(),
        });
    }

    let total_h = rows as f64 * CORE_ROW_HEIGHT + (rows.saturating_sub(1) as f64) * CORE_ROW_GAP;
    (out, total_h)
}

/// Semantic thermal severity bands matching macOS thermal intuition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalLevel {
    /// `< 55°C` — cool teal/green
    Cool,
    /// `55°C .. 75°C` — warm amber/yellow
    Warm,
    /// `75°C .. 90°C` — hot orange
    Hot,
    /// `>= 90°C` — critical red
    Critical,
}

/// Classifies a Celsius temperature into semantic color stops:
/// `< 55°C` Cool -> `55..75°C` Warm -> `75..90°C` Hot -> `>= 90°C` Critical.
pub fn thermal_level(temp_c: f32) -> ThermalLevel {
    if !temp_c.is_finite() || temp_c < 55.0 {
        ThermalLevel::Cool
    } else if temp_c < 75.0 {
        ThermalLevel::Warm
    } else if temp_c < 90.0 {
        ThermalLevel::Hot
    } else {
        ThermalLevel::Critical
    }
}

/// Normalized fill fraction `[0.06 .. 1.0]` for horizontal thermal heat bars (maps `20°C..105°C`).
pub fn thermal_fill_ratio(temp_c: f32) -> f64 {
    if !temp_c.is_finite() {
        return 0.0;
    }
    (((temp_c - 20.0) / 85.0) as f64).clamp(0.06, 1.0)
}

/// Semantic memory pressure severity levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureLevel {
    Normal,
    Warning,
    Critical,
}

pub fn pressure_level(pct: u8) -> PressureLevel {
    if pct < 40 {
        PressureLevel::Normal
    } else if pct < 70 {
        PressureLevel::Warning
    } else {
        PressureLevel::Critical
    }
}

// ============================================================================
// Exact Dynamic Card Heights (shared by layout + drawing so nothing clips!)
// ============================================================================

pub const HEADER_CARD_HEIGHT: f64 = 48.0;

pub const SECTION_HEADER_H: f64 = 15.0;
pub const LEGEND_ROW_H: f64 = 12.0;

// CPU card internal geometry
pub const CPU_CHART_BOX_H: f64 = 56.0;
pub const CPU_PER_CORE_HEADER_H: f64 = 12.0;
pub const CPU_FALLBACK_BAR_H: f64 = 18.0;

// Thermal card internal geometry
pub const THERMAL_CHART_BOX_H: f64 = 50.0;
pub const SENSOR_ROW_H: f64 = 22.0;
pub const SENSOR_ROW_GAP: f64 = 5.0;
pub const SENSOR_FALLBACK_H: f64 = 16.0;

// Memory card internal geometry
pub const MEM_BAR_H: f64 = 10.0;
pub const MEM_LEGEND_H: f64 = 13.0;
pub const MEM_SWAP_ROW_H: f64 = 14.0;
pub const MEM_CHART_BOX_H: f64 = 48.0;

// Activity card internal geometry
pub const ACTIVITY_RAILS_H: f64 = 28.0;
pub const ACTIVITY_POWER_SPARK_H: f64 = 32.0;
pub const ACTIVITY_HW_ROW_H: f64 = 17.0;
pub const ACTIVITY_BAT_HEALTH_H: f64 = 19.0;
pub const ACTIVITY_IO_ROW_H: f64 = 24.0;
pub const ACTIVITY_IO_GAP: f64 = 5.0;

// Top Processes card internal geometry
pub const PROCESS_SUBHEADER_H: f64 = 11.0;
pub const PROCESS_ROW_H: f64 = 14.5;
pub const PROCESS_ROW_GAP: f64 = 2.0;
pub const MAX_DISPLAYED_PROCESSES: usize = 5;

// 5-Minute Forecast & Comparison card internal geometry
pub const FORECAST_TILES_H: f64 = 38.0;
pub const FORECAST_CHART_BOX_H: f64 = 62.0;
pub const FORECAST_XAXIS_H: f64 = 10.0;
pub const FORECAST_FOOTER_H: f64 = 13.0;

// Apple Silicon Die Floorplan & Anomaly Radar card internal geometry
pub const DIE_PACKAGE_H: f64 = 122.0;
pub const DIE_DIAG_H: f64 = 34.0;

// Battery Vampire, Wakeups & Sleep Drain card internal geometry
pub const VAMPIRE_SUBHEADER_H: f64 = 11.0;
pub const VAMPIRE_ROW_H: f64 = 16.5;
pub const VAMPIRE_ROW_GAP: f64 = 2.5;
pub const VAMPIRE_SLEEP_H: f64 = 36.0;
pub const MAX_DISPLAYED_VAMPIRES: usize = 5;

/// Returns whether the Forecast card should render the secondary CPU Temp comparison chart.
pub fn has_forecast_temp_chart(snapshot: &DashboardSnapshot) -> bool {
    snapshot.forecast.cpu_temp_c.is_some()
        || !snapshot.forecast.temp_timeline.past_actual.is_empty()
        || !snapshot.forecast.temp_timeline.future_predicted.is_empty()
}

/// Computes the exact required height (in points) for any card given visibility & data counts.
pub fn card_height(kind: CardKind, snapshot: &DashboardSnapshot) -> f64 {
    let vis = snapshot.visibility;
    let vertical_chrome = (CARD_OUTER_Y + CARD_PAD_Y) * 2.0; // 22.0 pt

    match kind {
        CardKind::Header => HEADER_CARD_HEIGHT,

        CardKind::Cpu => {
            let mut h = vertical_chrome + SECTION_HEADER_H;
            if vis.show_charts {
                h += 5.0 + LEGEND_ROW_H + 2.0 + CPU_CHART_BOX_H;
            }
            if vis.show_per_core {
                if !snapshot.cores.is_empty() {
                    let (_, grid_h) = compute_core_bar_layout(&snapshot.cores, 0.0, 0.0, CONTENT_W);
                    h += 7.0 + CPU_PER_CORE_HEADER_H + 4.0 + grid_h;
                } else {
                    h += 7.0 + CPU_FALLBACK_BAR_H;
                }
            }
            h.ceil()
        }

        CardKind::Thermal => {
            if !vis.show_thermals {
                return 0.0;
            }
            let mut h = vertical_chrome + SECTION_HEADER_H;
            if vis.show_charts {
                h += 5.0 + LEGEND_ROW_H + 2.0 + THERMAL_CHART_BOX_H;
            }
            let sensor_count = snapshot.sensors.len().min(MAX_DISPLAYED_SENSORS);
            if sensor_count > 0 {
                let rows = sensor_count.div_ceil(2);
                let grid_h =
                    rows as f64 * SENSOR_ROW_H + (rows.saturating_sub(1) as f64) * SENSOR_ROW_GAP;
                h += 7.0 + grid_h;
            } else {
                h += 7.0 + SENSOR_FALLBACK_H;
            }
            h.ceil()
        }

        CardKind::Memory => {
            if !vis.show_memory {
                return 0.0;
            }
            let mut h = vertical_chrome
                + SECTION_HEADER_H
                + 7.0
                + MEM_BAR_H
                + 5.0
                + MEM_LEGEND_H
                + 4.0
                + MEM_SWAP_ROW_H;
            if vis.show_charts {
                h += 7.0 + LEGEND_ROW_H + 2.0 + MEM_CHART_BOX_H;
            }
            h.ceil()
        }

        CardKind::Activity => {
            if !vis.show_activity {
                return 0.0;
            }
            let mut h = vertical_chrome + SECTION_HEADER_H + 6.0 + ACTIVITY_RAILS_H;
            if vis.show_charts {
                h += 6.0 + ACTIVITY_POWER_SPARK_H;
            }
            h += 7.0 + ACTIVITY_HW_ROW_H;
            if snapshot.activity.battery_details.is_some() {
                h += 5.0 + ACTIVITY_BAT_HEALTH_H;
            }
            h += 6.0 + ACTIVITY_IO_ROW_H + ACTIVITY_IO_GAP + ACTIVITY_IO_ROW_H;
            h.ceil()
        }

        CardKind::Processes => {
            if !vis.show_processes {
                return 0.0;
            }
            let rows = snapshot
                .top_cpu_processes
                .len()
                .max(snapshot.top_ram_processes.len())
                .clamp(1, MAX_DISPLAYED_PROCESSES);
            let rows_h =
                rows as f64 * PROCESS_ROW_H + (rows.saturating_sub(1) as f64) * PROCESS_ROW_GAP;
            let h = vertical_chrome + SECTION_HEADER_H + 5.0 + PROCESS_SUBHEADER_H + 3.0 + rows_h;
            h.ceil()
        }

        CardKind::Forecast => {
            if !vis.show_forecast {
                return 0.0;
            }
            let mut h = vertical_chrome + SECTION_HEADER_H + 6.0 + FORECAST_TILES_H;
            if vis.show_charts {
                // Chart 1: CPU Load Forecast vs Actual
                h += 7.0 + LEGEND_ROW_H + 2.0 + FORECAST_CHART_BOX_H + FORECAST_XAXIS_H;
                // Chart 2: CPU Temp Forecast vs Actual (when temp data is available)
                if has_forecast_temp_chart(snapshot) {
                    h += 6.0 + LEGEND_ROW_H + 2.0 + FORECAST_CHART_BOX_H + FORECAST_XAXIS_H;
                }
            }
            h += 6.0 + FORECAST_FOOTER_H;
            h.ceil()
        }

        CardKind::SiliconDie => {
            if !vis.show_silicon_die {
                return 0.0;
            }
            let h = vertical_chrome + SECTION_HEADER_H + 6.0 + DIE_PACKAGE_H + 6.0 + DIE_DIAG_H;
            h.ceil()
        }

        CardKind::BatteryVampire => {
            if !vis.show_battery_vampire {
                return 0.0;
            }
            let rows = snapshot
                .vampire
                .top_vampires
                .len()
                .clamp(1, MAX_DISPLAYED_VAMPIRES);
            let rows_h =
                rows as f64 * VAMPIRE_ROW_H + (rows.saturating_sub(1) as f64) * VAMPIRE_ROW_GAP;
            let h = vertical_chrome
                + SECTION_HEADER_H
                + 6.0
                + VAMPIRE_SUBHEADER_H
                + 3.0
                + rows_h
                + 6.0
                + VAMPIRE_SLEEP_H;
            h.ceil()
        }
    }
}

/// Returns the ordered list of cards visible under `snapshot.visibility`.
pub fn visible_cards(snapshot: &DashboardSnapshot) -> Vec<CardKind> {
    CardKind::ALL
        .into_iter()
        .filter(|k| k.is_visible(snapshot.visibility))
        .collect()
}
