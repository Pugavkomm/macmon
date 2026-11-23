#![allow(dead_code)]

//! Heuristic 5-minute system telemetry forecasting and Actual-vs-Predicted comparison engine.
//!
//! Architecture:
//! - Uniform 10-second time grid (`FORECAST_BUCKET_SECS = 10`) decoupled from the polling
//!   interval (`1s`/`2s`/`3s`/`5s`), so changing `Update Interval` never distorts the
//!   5-minute (`FORECAST_HORIZON_STEPS = 30`) forecast horizon.
//! - Fixed-capacity ring buffers with zero unbounded memory growth.
//! - Per-metric domain heuristics layered on Holt's Damped Double Exponential Smoothing
//!   (Gardner-McKenzie damped trend):
//!   - CPU Load: spike-damping Huber trend cap + persistence-modulated mean reversion toward
//!     a slower EMA baseline.
//!   - CPU Temperature: Holt damped trend blended with a Newton-cooling thermal equilibrium
//!     trajectory coupled to forecasted SoC power via online ridge-regularized thermal gain.
//!   - RAM Usage: low-noise monotonic drift-sensitive damping (`phi = 0.95`).
//!   - SoC Power: damped Holt with mild baseline mean reversion.
//! - Confidence corridors derived from exponentially smoothed one-step residual dispersion
//!   (`ewma_abs_err`), scaled by `sqrt(h)` and clamped to each metric's physical domain.
//! - Actual-vs-Predicted verification comparing each newly committed bucket against the
//!   exact earlier forecast made for that bucket (`60s..290s` during warm-up, maturing to
//!   exact `300s` = 5-minute lag once 5 minutes have elapsed), plus rolling MAE and RMSE.

pub const FORECAST_BUCKET_SECS: u32 = 10;
pub const FORECAST_HORIZON_STEPS: usize = 30;
pub const FORECAST_ALGORITHM_NAME: &str = "Holt Damped + Thermal";

/// Minimum matured comparison lag in buckets during warm-up (`6 * 10s = 60s`).
const MIN_COMPARISON_LAG_BUCKETS: usize = 6;
/// Number of past buckets retained in the rolling 5-minute comparison window.
const WINDOW_BUCKETS: usize = FORECAST_HORIZON_STEPS;
/// Ring capacity for past forecast trajectories (30 buckets = exact 5m lookback).
const TRAJECTORY_RING_CAP: usize = FORECAST_HORIZON_STEPS;
/// EWMA smoothing factor for one-step residual magnitude (`ewma_abs_err`).
const ERR_EWMA_ALPHA: f32 = 0.25;
/// Multiplier translating EWMA absolute residual into ~80% confidence corridor half-width.
const CONFIDENCE_BAND_K: f32 = 1.25;
/// Maximum single-call `dt_secs` processed (guards against long system sleep/wake gaps).
const MAX_SINGLE_DT_SECS: f32 = 300.0;

/// Thermal inertia time constant in 10-second buckets (`12 * 10s = 120s`).
const THERMAL_TIME_CONST_BUCKETS: f32 = 12.0;
/// Maximum weight given to Newton-cooling thermal equilibrium at long horizons.
const THERMAL_COUPLING_MAX: f32 = 0.38;
/// Horizon ramp time constant (in buckets) for thermal coupling blend.
const THERMAL_COUPLING_TAU: f32 = 8.0;
/// Prior thermal resistance (°C per Watt) for Bayesian ridge regularization.
const THERMAL_GAIN_PRIOR: f32 = 1.15;
/// Ridge prior strength (W^2) preventing noisy gain estimates during flat power.
const THERMAL_GAIN_PRIOR_WEIGHT: f32 = 8.0;
const THERMAL_GAIN_MIN: f32 = 0.35;
const THERMAL_GAIN_MAX: f32 = 2.20;

const CPU_BOUNDS: MetricBounds = MetricBounds {
    min: 0.0,
    max: 100.0,
};
const TEMP_BOUNDS: MetricBounds = MetricBounds {
    min: 20.0,
    max: 115.0,
};
const RAM_BOUNDS: MetricBounds = MetricBounds {
    min: 0.0,
    max: 100.0,
};
const SOC_BOUNDS: MetricBounds = MetricBounds {
    min: 0.0,
    max: 150.0,
};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ForecastSampleInput {
    pub cpu_load_pct: f32,
    pub cpu_temp_c: Option<f32>,
    pub ram_pct: f32,
    pub soc_power_w: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ForecastMetricReport {
    pub current: f32,
    pub predicted_5m: f32,
    pub mae: Option<f32>,
    pub rmse: Option<f32>,
    pub delta_5m: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForecastTimelineReport {
    pub past_actual: Vec<f32>,
    pub past_predicted: Vec<Option<f32>>,
    pub future_predicted: Vec<f32>,
    pub future_low: Vec<f32>,
    pub future_high: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForecastReport {
    pub elapsed_secs: u32,
    pub comparison_lag_secs: u32,
    pub matured_pairs: usize,
    pub algorithm_name: &'static str,
    pub cpu_load: ForecastMetricReport,
    pub cpu_temp_c: Option<ForecastMetricReport>,
    pub ram_pct: ForecastMetricReport,
    pub soc_power_w: ForecastMetricReport,
    pub cpu_timeline: ForecastTimelineReport,
    pub temp_timeline: ForecastTimelineReport,
}

#[derive(Debug, Clone, Copy)]
struct MetricBounds {
    min: f32,
    max: f32,
}

impl MetricBounds {
    #[inline]
    fn clamp(self, value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(self.min, self.max)
        } else {
            self.min
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HoltParams {
    alpha: f32,
    beta: f32,
    phi: f32,
    max_delta_for_trend: f32,
    baseline_alpha: f32,
    reversion_max: f32,
    reversion_tau: f32,
    dir_scale: f32,
    dir_alpha: f32,
    persistence_reversion_relief: f32,
    cold_start_err: f32,
    bounds: MetricBounds,
}

const CPU_PARAMS: HoltParams = HoltParams {
    alpha: 0.30,
    beta: 0.14,
    phi: 0.84,
    max_delta_for_trend: 8.0,
    baseline_alpha: 0.12,
    reversion_max: 0.55,
    reversion_tau: 10.0,
    dir_scale: 2.0,
    dir_alpha: 0.20,
    persistence_reversion_relief: 0.85,
    cold_start_err: 1.5,
    bounds: CPU_BOUNDS,
};

const TEMP_PARAMS: HoltParams = HoltParams {
    alpha: 0.35,
    beta: 0.16,
    phi: 0.90,
    max_delta_for_trend: 3.0,
    baseline_alpha: 0.0,
    reversion_max: 0.0,
    reversion_tau: 0.0,
    dir_scale: 0.0,
    dir_alpha: 0.0,
    persistence_reversion_relief: 0.0,
    cold_start_err: 0.8,
    bounds: TEMP_BOUNDS,
};

const RAM_PARAMS: HoltParams = HoltParams {
    alpha: 0.42,
    beta: 0.18,
    phi: 0.95,
    max_delta_for_trend: 2.0,
    baseline_alpha: 0.0,
    reversion_max: 0.0,
    reversion_tau: 0.0,
    dir_scale: 0.0,
    dir_alpha: 0.0,
    persistence_reversion_relief: 0.0,
    cold_start_err: 0.6,
    bounds: RAM_BOUNDS,
};

const SOC_PARAMS: HoltParams = HoltParams {
    alpha: 0.32,
    beta: 0.14,
    phi: 0.86,
    max_delta_for_trend: 5.0,
    baseline_alpha: 0.10,
    reversion_max: 0.35,
    reversion_tau: 12.0,
    dir_scale: 0.8,
    dir_alpha: 0.20,
    persistence_reversion_relief: 0.80,
    cold_start_err: 0.5,
    bounds: SOC_BOUNDS,
};

#[derive(Debug, Clone, Copy, Default)]
struct BucketRecord {
    actual: f32,
    predicted: Option<f32>,
    lag_buckets: u8,
}

#[derive(Debug, Clone)]
struct ComparisonRing {
    buf: [BucketRecord; WINDOW_BUCKETS],
    head: usize,
    len: usize,
}

impl ComparisonRing {
    fn new() -> Self {
        Self {
            buf: [BucketRecord::default(); WINDOW_BUCKETS],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, record: BucketRecord) {
        self.buf[self.head] = record;
        self.head = (self.head + 1) % WINDOW_BUCKETS;
        if self.len < WINDOW_BUCKETS {
            self.len += 1;
        }
    }

    fn latest(&self) -> Option<BucketRecord> {
        if self.len == 0 {
            return None;
        }
        let idx = if self.head == 0 {
            WINDOW_BUCKETS - 1
        } else {
            self.head - 1
        };
        Some(self.buf[idx])
    }

    fn iter(&self) -> ComparisonRingIter<'_> {
        let start = if self.len < WINDOW_BUCKETS {
            0
        } else {
            self.head
        };
        ComparisonRingIter {
            ring: self,
            start,
            offset: 0,
        }
    }
}

struct ComparisonRingIter<'a> {
    ring: &'a ComparisonRing,
    start: usize,
    offset: usize,
}

impl<'a> Iterator for ComparisonRingIter<'a> {
    type Item = BucketRecord;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.ring.len {
            return None;
        }
        let idx = (self.start + self.offset) % WINDOW_BUCKETS;
        self.offset += 1;
        Some(self.ring.buf[idx])
    }
}

#[derive(Debug, Clone)]
struct TrajectoryRing {
    buf: [[f32; FORECAST_HORIZON_STEPS]; TRAJECTORY_RING_CAP],
    head: usize,
    len: usize,
}

impl TrajectoryRing {
    fn new() -> Self {
        Self {
            buf: [[0.0; FORECAST_HORIZON_STEPS]; TRAJECTORY_RING_CAP],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, traj: [f32; FORECAST_HORIZON_STEPS]) {
        self.buf[self.head] = traj;
        self.head = (self.head + 1) % TRAJECTORY_RING_CAP;
        if self.len < TRAJECTORY_RING_CAP {
            self.len += 1;
        }
    }

    /// Returns the forecast trajectory stored `buckets_ago` commits earlier (`1..=len`).
    fn get_ago(&self, buckets_ago: usize) -> Option<&[f32; FORECAST_HORIZON_STEPS]> {
        if buckets_ago == 0 || buckets_ago > self.len {
            return None;
        }
        let idx = (self.head + TRAJECTORY_RING_CAP - buckets_ago) % TRAJECTORY_RING_CAP;
        Some(&self.buf[idx])
    }
}

#[derive(Debug, Clone)]
struct MetricTracker {
    params: HoltParams,
    buckets_seen: usize,
    level: f32,
    trend: f32,
    slow_baseline: f32,
    dir_ema: f32,
    last_actual: f32,
    ewma_abs_err: f32,
    trajectories: TrajectoryRing,
    history: ComparisonRing,
    latest_future: [f32; FORECAST_HORIZON_STEPS],
    latest_low: [f32; FORECAST_HORIZON_STEPS],
    latest_high: [f32; FORECAST_HORIZON_STEPS],
}

impl MetricTracker {
    fn new(params: HoltParams) -> Self {
        Self {
            params,
            buckets_seen: 0,
            level: 0.0,
            trend: 0.0,
            slow_baseline: 0.0,
            dir_ema: 0.0,
            last_actual: 0.0,
            ewma_abs_err: 0.0,
            trajectories: TrajectoryRing::new(),
            history: ComparisonRing::new(),
            latest_future: [0.0; FORECAST_HORIZON_STEPS],
            latest_low: [0.0; FORECAST_HORIZON_STEPS],
            latest_high: [0.0; FORECAST_HORIZON_STEPS],
        }
    }

    /// Records the bucket actual, verifies against the matured past forecast, updates Holt
    /// damped state, and returns the 30-step Holt (+ optional baseline reversion) trajectory.
    fn update_holt(&mut self, actual: f32) -> [f32; FORECAST_HORIZON_STEPS] {
        let y = self.params.bounds.clamp(actual);
        let k = self.buckets_seen;

        // Compare against earlier forecast for this exact bucket before storing the new one.
        let (lag_buckets, matched_pred) = if k >= FORECAST_HORIZON_STEPS {
            let lag = FORECAST_HORIZON_STEPS;
            (lag, self.trajectories.get_ago(lag).map(|t| t[lag - 1]))
        } else if k >= MIN_COMPARISON_LAG_BUCKETS {
            let lag = k;
            (lag, self.trajectories.get_ago(lag).map(|t| t[lag - 1]))
        } else {
            (0, None)
        };

        self.history.push(BucketRecord {
            actual: y,
            predicted: matched_pred,
            lag_buckets: lag_buckets as u8,
        });

        if k == 0 {
            self.level = y;
            self.trend = 0.0;
            self.slow_baseline = y;
            self.dir_ema = 0.0;
            self.ewma_abs_err = 0.0;
        } else {
            // Measure one-step residual against the actual forecast issued at bucket `k - 1`.
            let one_step_pred = self.latest_future[0];
            let abs_err = (y - one_step_pred).abs();
            if k == 1 {
                self.ewma_abs_err = abs_err;
            } else {
                self.ewma_abs_err =
                    ERR_EWMA_ALPHA * abs_err + (1.0 - ERR_EWMA_ALPHA) * self.ewma_abs_err;
            }

            // Direction persistence EMA distinguishes sustained ramps from isolated spikes.
            let raw_step = y - self.last_actual;
            if self.params.dir_scale > 0.0 {
                let dir = (raw_step / self.params.dir_scale).clamp(-1.0, 1.0);
                self.dir_ema =
                    self.params.dir_alpha * dir + (1.0 - self.params.dir_alpha) * self.dir_ema;
            }

            // Gardner-McKenzie Holt's Damped Double Exponential Smoothing.
            let prev_level = self.level;
            let damped_prev = prev_level + self.params.phi * self.trend;
            let new_level = self
                .params
                .bounds
                .clamp(self.params.alpha * y + (1.0 - self.params.alpha) * damped_prev);

            let level_delta = (new_level - prev_level)
                .clamp(-self.params.max_delta_for_trend, self.params.max_delta_for_trend);
            let new_trend = (self.params.beta * level_delta
                + (1.0 - self.params.beta) * self.params.phi * self.trend)
                .clamp(-self.params.max_delta_for_trend, self.params.max_delta_for_trend);

            self.level = new_level;
            self.trend = new_trend;

            if self.params.baseline_alpha > 0.0 {
                self.slow_baseline = self.params.baseline_alpha * y
                    + (1.0 - self.params.baseline_alpha) * self.slow_baseline;
            } else {
                self.slow_baseline = new_level;
            }
        }

        self.last_actual = y;
        self.buckets_seen += 1;

        let mut traj = [0.0f32; FORECAST_HORIZON_STEPS];
        let mut phi_pow = 1.0f32;
        let mut phi_sum = 0.0f32;
        let persistence = self.dir_ema.abs().clamp(0.0, 1.0);
        let eff_rev_max = self.params.reversion_max
            * (1.0 - self.params.persistence_reversion_relief * persistence);

        for (idx, slot) in traj.iter_mut().enumerate() {
            let h = (idx + 1) as f32;
            phi_pow *= self.params.phi;
            phi_sum += phi_pow;

            let holt = self.level + phi_sum * self.trend;
            let val = if eff_rev_max > 0.0 && self.params.reversion_tau > 0.0 {
                let w_rev = eff_rev_max * (1.0 - (-h / self.params.reversion_tau).exp());
                (1.0 - w_rev) * holt + w_rev * self.slow_baseline
            } else {
                holt
            };
            *slot = self.params.bounds.clamp(val);
        }

        traj
    }

    /// Commits the final 30-step forecast trajectory and updates its confidence corridor.
    fn finalize_forecast(&mut self, mut traj: [f32; FORECAST_HORIZON_STEPS]) {
        for v in &mut traj {
            *v = self.params.bounds.clamp(*v);
        }
        self.latest_future = traj;
        self.trajectories.push(traj);

        let err_scale = if self.buckets_seen <= 1 {
            self.params.cold_start_err
        } else {
            self.ewma_abs_err
        };

        for idx in 0..FORECAST_HORIZON_STEPS {
            let h = (idx + 1) as f32;
            let half_width = (CONFIDENCE_BAND_K * err_scale * h.sqrt()).max(0.0);
            let center = traj[idx];
            self.latest_low[idx] = self.params.bounds.clamp(center - half_width);
            self.latest_high[idx] = self.params.bounds.clamp(center + half_width);
        }
    }

    fn error_metrics(&self) -> (usize, Option<f32>, Option<f32>) {
        let mut count = 0usize;
        let mut abs_sum = 0.0f64;
        let mut sq_sum = 0.0f64;

        for rec in self.history.iter() {
            if let Some(pred) = rec.predicted {
                let err = (rec.actual - pred) as f64;
                abs_sum += err.abs();
                sq_sum += err * err;
                count += 1;
            }
        }

        if count == 0 {
            (0, None, None)
        } else {
            let n = count as f64;
            (
                count,
                Some((abs_sum / n) as f32),
                Some((sq_sum / n).sqrt() as f32),
            )
        }
    }

    fn metric_report(&self, live_current: Option<f32>) -> ForecastMetricReport {
        let current = live_current
            .map(|v| self.params.bounds.clamp(v))
            .unwrap_or_else(|| {
                if self.buckets_seen > 0 {
                    self.last_actual
                } else {
                    0.0
                }
            });

        let predicted_5m = if self.buckets_seen > 0 {
            self.latest_future[FORECAST_HORIZON_STEPS - 1]
        } else {
            current
        };

        let (_, mae, rmse) = self.error_metrics();
        ForecastMetricReport {
            current,
            predicted_5m,
            mae,
            rmse,
            delta_5m: predicted_5m - current,
        }
    }

    fn timeline_report(&self, live_current: Option<f32>) -> ForecastTimelineReport {
        if self.buckets_seen == 0 {
            if let Some(cur) = live_current {
                let c = self.params.bounds.clamp(cur);
                let mut future_predicted = Vec::with_capacity(FORECAST_HORIZON_STEPS);
                let mut future_low = Vec::with_capacity(FORECAST_HORIZON_STEPS);
                let mut future_high = Vec::with_capacity(FORECAST_HORIZON_STEPS);
                for idx in 0..FORECAST_HORIZON_STEPS {
                    let h = (idx + 1) as f32;
                    let half = CONFIDENCE_BAND_K * self.params.cold_start_err * h.sqrt();
                    future_predicted.push(c);
                    future_low.push(self.params.bounds.clamp(c - half));
                    future_high.push(self.params.bounds.clamp(c + half));
                }
                return ForecastTimelineReport {
                    past_actual: Vec::new(),
                    past_predicted: Vec::new(),
                    future_predicted,
                    future_low,
                    future_high,
                };
            }
            return ForecastTimelineReport::default();
        }

        let mut past_actual = Vec::with_capacity(self.history.len);
        let mut past_predicted = Vec::with_capacity(self.history.len);
        for rec in self.history.iter() {
            past_actual.push(rec.actual);
            past_predicted.push(rec.predicted);
        }

        ForecastTimelineReport {
            past_actual,
            past_predicted,
            future_predicted: self.latest_future.to_vec(),
            future_low: self.latest_low.to_vec(),
            future_high: self.latest_high.to_vec(),
        }
    }

    fn latest_lag_secs(&self) -> u32 {
        self.history
            .latest()
            .map(|r| r.lag_buckets as u32 * FORECAST_BUCKET_SECS)
            .unwrap_or(0)
    }
}

/// Online Newton-cooling thermal equilibrium estimator coupled to forecasted SoC power.
///
/// Tracks a thermally-lagged effective power `p_eff` (first-order low-pass matching
/// `THERMAL_TIME_CONST_BUCKETS`) so `(p_eff, temp_c)` stay in phase during rapid load
/// transients, avoiding phase-lag attenuation of the estimated thermal gain `R_th`.
#[derive(Debug, Clone)]
struct ThermalCoupler {
    initialized: bool,
    p_eff: f32,
    mean_p: f32,
    mean_t: f32,
    var_p: f32,
    cov_pt: f32,
}

impl ThermalCoupler {
    fn new() -> Self {
        Self {
            initialized: false,
            p_eff: 0.0,
            mean_p: 0.0,
            mean_t: 0.0,
            var_p: 0.0,
            cov_pt: 0.0,
        }
    }

    fn update(&mut self, power_w: f32, temp_c: f32) {
        let p = SOC_BOUNDS.clamp(power_w);
        let t = TEMP_BOUNDS.clamp(temp_c);
        if !self.initialized {
            self.initialized = true;
            self.p_eff = p;
            self.mean_p = p;
            self.mean_t = t;
            self.var_p = 0.0;
            self.cov_pt = 0.0;
            return;
        }
        let lag_alpha = 1.0 - (-1.0 / THERMAL_TIME_CONST_BUCKETS).exp();
        self.p_eff += lag_alpha * (p - self.p_eff);

        let dp = self.p_eff - self.mean_p;
        let dt = t - self.mean_t;
        const ALPHA: f32 = 0.06;
        self.mean_p += ALPHA * dp;
        self.mean_t += ALPHA * dt;
        self.var_p = (1.0 - ALPHA) * self.var_p + ALPHA * dp * dp;
        self.cov_pt = (1.0 - ALPHA) * self.cov_pt + ALPHA * dp * dt;
    }

    fn thermal_gain(&self) -> f32 {
        let numerator = self.cov_pt + THERMAL_GAIN_PRIOR_WEIGHT * THERMAL_GAIN_PRIOR;
        let denominator = self.var_p + THERMAL_GAIN_PRIOR_WEIGHT;
        (numerator / denominator).clamp(THERMAL_GAIN_MIN, THERMAL_GAIN_MAX)
    }

    fn project_newton_cooling(
        &self,
        start_temp: f32,
        power_forecast: &[f32; FORECAST_HORIZON_STEPS],
    ) -> [f32; FORECAST_HORIZON_STEPS] {
        let gain = self.thermal_gain();
        let step_decay = 1.0 - (-1.0 / THERMAL_TIME_CONST_BUCKETS).exp();
        let mut t_cur = TEMP_BOUNDS.clamp(start_temp);
        let mut out = [0.0f32; FORECAST_HORIZON_STEPS];

        for (idx, &p_hat) in power_forecast.iter().enumerate() {
            let t_eq = (self.mean_t + gain * (p_hat - self.mean_p)).clamp(TEMP_BOUNDS.min, 108.0);
            t_cur += step_decay * (t_eq - t_cur);
            t_cur = TEMP_BOUNDS.clamp(t_cur);
            out[idx] = t_cur;
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
struct BucketAccumulator {
    weight_secs: f64,
    cpu_load_sum: f64,
    ram_pct_sum: f64,
    soc_power_sum: f64,
    cpu_temp_sum: f64,
    cpu_temp_weight: f64,
}

impl BucketAccumulator {
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Deterministic, fixed-memory 5-minute forecasting & Actual-vs-Predicted verification engine.
#[derive(Debug, Clone)]
pub struct ForecastEngine {
    elapsed_secs_f64: f64,
    latest_sample: Option<ForecastSampleInput>,
    last_valid_temp_c: Option<f32>,
    bucket: BucketAccumulator,
    cpu_load: MetricTracker,
    cpu_temp: MetricTracker,
    ram_pct: MetricTracker,
    soc_power: MetricTracker,
    thermal: ThermalCoupler,
}

impl Default for ForecastEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ForecastEngine {
    pub fn new() -> Self {
        Self {
            elapsed_secs_f64: 0.0,
            latest_sample: None,
            last_valid_temp_c: None,
            bucket: BucketAccumulator::default(),
            cpu_load: MetricTracker::new(CPU_PARAMS),
            cpu_temp: MetricTracker::new(TEMP_PARAMS),
            ram_pct: MetricTracker::new(RAM_PARAMS),
            soc_power: MetricTracker::new(SOC_PARAMS),
            thermal: ThermalCoupler::new(),
        }
    }

    /// Resets all accumulated state, ring buffers, and models cleanly.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    fn sanitize_input(&self, input: ForecastSampleInput) -> ForecastSampleInput {
        let fallback = self.latest_sample.unwrap_or_default();
        let cpu_load_pct = if input.cpu_load_pct.is_finite() {
            CPU_BOUNDS.clamp(input.cpu_load_pct)
        } else {
            fallback.cpu_load_pct
        };
        let cpu_temp_c = input
            .cpu_temp_c
            .and_then(|t| t.is_finite().then(|| TEMP_BOUNDS.clamp(t)));
        let ram_pct = if input.ram_pct.is_finite() {
            RAM_BOUNDS.clamp(input.ram_pct)
        } else {
            fallback.ram_pct
        };
        let soc_power_w = if input.soc_power_w.is_finite() {
            SOC_BOUNDS.clamp(input.soc_power_w)
        } else {
            fallback.soc_power_w
        };

        ForecastSampleInput {
            cpu_load_pct,
            cpu_temp_c,
            ram_pct,
            soc_power_w,
        }
    }

    /// Feeds one telemetry observation spanning `dt_secs` seconds into the uniform 10-second grid.
    pub fn push_sample(&mut self, input: ForecastSampleInput, dt_secs: f32) {
        let s = self.sanitize_input(input);
        self.latest_sample = Some(s);
        if let Some(t) = s.cpu_temp_c {
            self.last_valid_temp_c = Some(t);
        }

        let dt = if dt_secs.is_finite() && dt_secs > 0.0 {
            dt_secs.min(MAX_SINGLE_DT_SECS) as f64
        } else {
            0.0
        };
        if dt <= 0.0 {
            return;
        }

        let bucket_size = FORECAST_BUCKET_SECS as f64;
        let mut remaining = dt;

        while remaining > 1e-7 {
            let space = (bucket_size - self.bucket.weight_secs).max(0.0);
            let take = remaining.min(space);

            self.bucket.cpu_load_sum += s.cpu_load_pct as f64 * take;
            self.bucket.ram_pct_sum += s.ram_pct as f64 * take;
            self.bucket.soc_power_sum += s.soc_power_w as f64 * take;
            if let Some(t) = s.cpu_temp_c {
                self.bucket.cpu_temp_sum += t as f64 * take;
                self.bucket.cpu_temp_weight += take;
            }
            self.bucket.weight_secs += take;
            self.elapsed_secs_f64 += take;
            remaining -= take;

            if self.bucket.weight_secs >= bucket_size - 1e-6 {
                let w = self.bucket.weight_secs.max(1e-9);
                let cpu_mean = (self.bucket.cpu_load_sum / w) as f32;
                let ram_mean = (self.bucket.ram_pct_sum / w) as f32;
                let soc_mean = (self.bucket.soc_power_sum / w) as f32;
                let temp_mean = if self.bucket.cpu_temp_weight > 0.0 {
                    Some((self.bucket.cpu_temp_sum / self.bucket.cpu_temp_weight) as f32)
                } else {
                    None
                };
                self.bucket.reset();
                self.commit_bucket(cpu_mean, temp_mean, ram_mean, soc_mean);
            }
        }
    }

    fn commit_bucket(
        &mut self,
        cpu_mean: f32,
        temp_mean: Option<f32>,
        ram_mean: f32,
        soc_mean: f32,
    ) {
        // 1. CPU Load (damped Holt + persistence-aware baseline mean reversion)
        let cpu_traj = self.cpu_load.update_holt(cpu_mean);
        self.cpu_load.finalize_forecast(cpu_traj);

        // 2. RAM % (low-noise drift-sensitive damped Holt)
        let ram_traj = self.ram_pct.update_holt(ram_mean);
        self.ram_pct.finalize_forecast(ram_traj);

        // 3. SoC Power (damped Holt + mild baseline reversion; updated before CPU Temp)
        let soc_traj = self.soc_power.update_holt(soc_mean);
        self.soc_power.finalize_forecast(soc_traj);

        // 4. CPU Temperature (damped Holt blended with Newton-cooling SoC power coupling)
        if let Some(temp_val) = temp_mean.or(self.last_valid_temp_c) {
            self.last_valid_temp_c = Some(TEMP_BOUNDS.clamp(temp_val));
            self.thermal.update(soc_mean, temp_val);
            let holt_temp_traj = self.cpu_temp.update_holt(temp_val);
            let phys_temp_traj = self
                .thermal
                .project_newton_cooling(self.cpu_temp.level, &self.soc_power.latest_future);

            let mut blended = [0.0f32; FORECAST_HORIZON_STEPS];
            for idx in 0..FORECAST_HORIZON_STEPS {
                let h = (idx + 1) as f32;
                let w_th = THERMAL_COUPLING_MAX * (1.0 - (-h / THERMAL_COUPLING_TAU).exp());
                let val = (1.0 - w_th) * holt_temp_traj[idx] + w_th * phys_temp_traj[idx];
                blended[idx] = TEMP_BOUNDS.clamp(val);
            }
            self.cpu_temp.finalize_forecast(blended);
        }
    }

    /// Produces a complete snapshot of forecasts, confidence corridors, and Actual-vs-Predicted stats.
    pub fn report(&self) -> ForecastReport {
        let live_cpu = self.latest_sample.map(|s| s.cpu_load_pct);
        let live_ram = self.latest_sample.map(|s| s.ram_pct);
        let live_soc = self.latest_sample.map(|s| s.soc_power_w);
        let live_temp = self
            .latest_sample
            .and_then(|s| s.cpu_temp_c)
            .or(self.last_valid_temp_c);

        let (matured_pairs, _, _) = self.cpu_load.error_metrics();
        let comparison_lag_secs = self.cpu_load.latest_lag_secs();
        let elapsed_secs = (self.elapsed_secs_f64 + 1e-4).floor().max(0.0) as u32;

        let cpu_temp_c = if self.cpu_temp.buckets_seen > 0 || live_temp.is_some() {
            Some(self.cpu_temp.metric_report(live_temp))
        } else {
            None
        };

        let temp_timeline = if self.cpu_temp.buckets_seen > 0 || live_temp.is_some() {
            self.cpu_temp.timeline_report(live_temp)
        } else {
            ForecastTimelineReport::default()
        };

        ForecastReport {
            elapsed_secs,
            comparison_lag_secs,
            matured_pairs,
            algorithm_name: FORECAST_ALGORITHM_NAME,
            cpu_load: self.cpu_load.metric_report(live_cpu),
            cpu_temp_c,
            ram_pct: self.ram_pct.metric_report(live_ram),
            soc_power_w: self.soc_power.metric_report(live_soc),
            cpu_timeline: self.cpu_load.timeline_report(live_cpu),
            temp_timeline,
        }
    }

    /// Seeds a real `ForecastEngine` with 10 minutes (60 buckets) of realistic converging
    /// telemetry anchored to `live` so `--render-preview` shows genuine matured 5-minute
    /// Actual-vs-Predicted comparisons alongside 5-minute future projections.
    pub fn seed_demo_from_live(live: ForecastSampleInput) -> Self {
        let mut engine = Self::new();
        let base_cpu = if live.cpu_load_pct.is_finite() {
            CPU_BOUNDS.clamp(live.cpu_load_pct)
        } else {
            28.0
        };
        let base_temp = live
            .cpu_temp_c
            .and_then(|t| t.is_finite().then(|| TEMP_BOUNDS.clamp(t)));
        let base_ram = if live.ram_pct.is_finite() {
            RAM_BOUNDS.clamp(live.ram_pct)
        } else {
            58.0
        };
        let base_soc = if live.soc_power_w.is_finite() {
            SOC_BOUNDS.clamp(live.soc_power_w)
        } else {
            7.2
        };

        let total_buckets = FORECAST_HORIZON_STEPS * 2; // 60 buckets = 10 minutes
        for i in 0..total_buckets {
            let t = i as f32 / (total_buckets - 1) as f32;
            let s = 1.0 - t; // tapers smoothly to 0.0 at final live bucket
            let s_sqrt = s.sqrt();

            let cpu_delta = -4.5 * s
                + (t * 8.5).sin() * 6.5 * s_sqrt
                + (t * 17.0 + 0.4).sin() * 2.4 * s;
            let soc_delta = -1.6 * s
                + (t * 8.5 - 0.15).sin() * 1.9 * s_sqrt
                + (t * 17.0 + 0.4).sin() * 0.6 * s;
            let temp_delta = -2.2 * s
                + (t * 8.5 - 0.45).sin() * 2.2 * s_sqrt
                + (t * 13.0 + 0.3).sin() * 0.6 * s;
            let ram_delta = -2.8 * s + (t * 5.0).sin() * 0.7 * s;

            let sample = ForecastSampleInput {
                cpu_load_pct: CPU_BOUNDS.clamp(base_cpu + cpu_delta),
                cpu_temp_c: base_temp.map(|bt| TEMP_BOUNDS.clamp(bt + temp_delta)),
                ram_pct: RAM_BOUNDS.clamp(base_ram + ram_delta),
                soc_power_w: SOC_BOUNDS.clamp(base_soc + soc_delta),
            };
            engine.push_sample(sample, FORECAST_BUCKET_SECS as f32);
        }

        engine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(cpu: f32, temp: Option<f32>, ram: f32, soc: f32) -> ForecastSampleInput {
        ForecastSampleInput {
            cpu_load_pct: cpu,
            cpu_temp_c: temp,
            ram_pct: ram,
            soc_power_w: soc,
        }
    }

    #[test]
    fn test_constant_series_zero_error_and_exact_convergence() {
        let mut engine = ForecastEngine::new();
        let s = sample(35.0, Some(48.5), 62.0, 8.2);

        for _ in 0..60 {
            engine.push_sample(s, 10.0);
        }

        let r = engine.report();
        assert_eq!(r.elapsed_secs, 600);
        assert_eq!(r.comparison_lag_secs, 300);
        assert_eq!(r.matured_pairs, 30);
        assert_eq!(r.algorithm_name, FORECAST_ALGORITHM_NAME);

        assert!((r.cpu_load.current - 35.0).abs() < 1e-4);
        assert!((r.cpu_load.predicted_5m - 35.0).abs() < 1e-4);
        assert!(r.cpu_load.delta_5m.abs() < 1e-4);
        assert!(r.cpu_load.mae.unwrap() < 1e-4);
        assert!(r.cpu_load.rmse.unwrap() < 1e-4);

        let temp = r.cpu_temp_c.expect("temp report should exist");
        assert!((temp.current - 48.5).abs() < 1e-4);
        assert!((temp.predicted_5m - 48.5).abs() < 1e-4);
        assert!(temp.mae.unwrap() < 1e-4);
        assert!(temp.rmse.unwrap() < 1e-4);

        assert!((r.ram_pct.predicted_5m - 62.0).abs() < 1e-4);
        assert!(r.ram_pct.mae.unwrap() < 1e-4);
        assert!((r.soc_power_w.predicted_5m - 8.2).abs() < 1e-4);
        assert!(r.soc_power_w.mae.unwrap() < 1e-4);

        assert_eq!(r.cpu_timeline.past_actual.len(), 30);
        assert_eq!(r.cpu_timeline.past_predicted.len(), 30);
        assert!(r.cpu_timeline.past_predicted.iter().all(|p| p.is_some()));
        assert_eq!(r.cpu_timeline.future_predicted.len(), 30);
    }

    #[test]
    fn test_domain_bounds_and_non_finite_sanitization() {
        let mut engine = ForecastEngine::new();

        // Feed extreme ramp and non-finite inputs
        for i in 0..40 {
            let cpu = (i as f32) * 8.0;
            let temp = Some(30.0 + (i as f32) * 5.0);
            let ram = (i as f32) * 6.0;
            let soc = (i as f32) * 10.0;
            engine.push_sample(sample(cpu, temp, ram, soc), 10.0);
        }
        engine.push_sample(
            sample(f32::NAN, Some(f32::INFINITY), f32::NEG_INFINITY, f32::NAN),
            10.0,
        );

        let r = engine.report();
        assert!(r.cpu_load.predicted_5m.is_finite());
        assert!((0.0..=100.0).contains(&r.cpu_load.predicted_5m));
        assert!((0.0..=100.0).contains(&r.ram_pct.predicted_5m));
        assert!((0.0..=150.0).contains(&r.soc_power_w.predicted_5m));

        let temp = r.cpu_temp_c.unwrap();
        assert!(temp.predicted_5m.is_finite());
        assert!((20.0..=115.0).contains(&temp.predicted_5m));

        for i in 0..FORECAST_HORIZON_STEPS {
            let cl = r.cpu_timeline.future_low[i];
            let cp = r.cpu_timeline.future_predicted[i];
            let ch = r.cpu_timeline.future_high[i];
            assert!(cl.is_finite() && cp.is_finite() && ch.is_finite());
            assert!((0.0..=100.0).contains(&cl) && (0.0..=100.0).contains(&ch));
            assert!(cl <= cp && cp <= ch);

            let tl = r.temp_timeline.future_low[i];
            let tp = r.temp_timeline.future_predicted[i];
            let th = r.temp_timeline.future_high[i];
            assert!(tl.is_finite() && tp.is_finite() && th.is_finite());
            assert!((20.0..=115.0).contains(&tl) && (20.0..=115.0).contains(&th));
            assert!(tl <= tp && tp <= th);
        }
    }

    #[test]
    fn test_brief_cpu_spike_reverts_while_sustained_load_stays_elevated() {
        // Case 1: Steady 20% baseline followed by a single 10s spike to 95%
        let mut spike_engine = ForecastEngine::new();
        for _ in 0..25 {
            spike_engine.push_sample(sample(20.0, Some(42.0), 50.0, 5.0), 10.0);
        }
        spike_engine.push_sample(sample(95.0, Some(48.0), 50.0, 22.0), 10.0);
        let spike_report = spike_engine.report();

        // A single spike must NOT forecast 80-100% CPU five minutes from now
        assert!(
            spike_report.cpu_load.predicted_5m < 50.0,
            "1-bucket CPU spike should be heavily damped/reverted, got {:.2}%",
            spike_report.cpu_load.predicted_5m
        );
        assert!(
            spike_report.cpu_load.predicted_5m > 20.0,
            "1-bucket CPU spike should still lift forecast slightly above 20%"
        );

        // Case 2: Sustained 80% load for 4 minutes (24 buckets)
        let mut sustained_engine = ForecastEngine::new();
        for _ in 0..25 {
            sustained_engine.push_sample(sample(20.0, Some(42.0), 50.0, 5.0), 10.0);
        }
        for _ in 0..24 {
            sustained_engine.push_sample(sample(80.0, Some(72.0), 55.0, 24.0), 10.0);
        }
        let sustained_report = sustained_engine.report();
        assert!(
            sustained_report.cpu_load.predicted_5m > 70.0,
            "sustained 80% load should stay elevated near 80%, got {:.2}%",
            sustained_report.cpu_load.predicted_5m
        );
    }

    #[test]
    fn test_thermal_coupling_rising_load_and_power_predicts_rising_temp() {
        // Compare two identical engines where temp is still flat at 44°C,
        // except engine B experiences a strong sustained SoC power jump (6W -> 28W).
        let mut flat_power = ForecastEngine::new();
        let mut high_power = ForecastEngine::new();

        for _ in 0..20 {
            let idle = sample(15.0, Some(44.0), 52.0, 6.0);
            flat_power.push_sample(idle, 10.0);
            high_power.push_sample(idle, 10.0);
        }

        // Now power ramps up for 6 buckets while temperature lags behind (barely nudging)
        for step in 1..=6 {
            let t_now = 44.0 + step as f32 * 0.4;
            flat_power.push_sample(sample(15.0, Some(t_now), 52.0, 6.0), 10.0);
            high_power.push_sample(
                sample(75.0, Some(t_now), 52.0, 6.0 + step as f32 * 3.8),
                10.0,
            );
        }

        let r_flat = flat_power.report();
        let r_high = high_power.report();
        let t_flat = r_flat.cpu_temp_c.unwrap();
        let t_high = r_high.cpu_temp_c.unwrap();

        assert!(
            t_high.predicted_5m > t_high.current + 3.0,
            "rising power should drive temp forecast noticeably higher: cur={:.2}, pred={:.2}",
            t_high.current,
            t_high.predicted_5m
        );
        assert!(
            t_high.predicted_5m > t_flat.predicted_5m + 2.5,
            "SoC thermal coupling should lift high-power temp forecast ({:.2}) above flat-power ({:.2})",
            t_high.predicted_5m,
            t_flat.predicted_5m
        );
    }

    #[test]
    fn test_ram_monotonic_drift_detection() {
        let mut engine = ForecastEngine::new();
        // Steady +0.3%/bucket RAM growth over 20 buckets (50.0% -> 55.7%)
        for i in 0..20 {
            let ram = 50.0 + i as f32 * 0.3;
            engine.push_sample(sample(25.0, Some(45.0), ram, 7.0), 10.0);
        }
        let r = engine.report();
        assert!(
            r.ram_pct.predicted_5m > r.ram_pct.current + 2.0,
            "monotonic RAM drift should project higher 5m RAM: cur={:.2}, pred={:.2}",
            r.ram_pct.current,
            r.ram_pct.predicted_5m
        );
        assert!(
            r.ram_pct.predicted_5m < 70.0,
            "damped trend should not overshoot excessively: pred={:.2}",
            r.ram_pct.predicted_5m
        );
    }

    #[test]
    fn test_time_grid_invariance_2s_vs_5s_over_600s() {
        let mut eng_2s = ForecastEngine::new();
        let mut eng_5s = ForecastEngine::new();

        // Piecewise-constant per 10s bucket signal (identical integral under 2s and 5s ticks)
        let bucket_signal = |bucket_idx: usize| -> ForecastSampleInput {
            let phase = (bucket_idx as f32) * 0.22;
            sample(
                32.0 + phase.sin() * 14.0,
                Some(47.0 + (phase - 0.4).sin() * 4.5),
                56.0 + (bucket_idx as f32) * 0.12,
                8.0 + phase.sin() * 3.0,
            )
        };

        // 300 ticks * 2s = 600s
        for tick in 0..300 {
            let bucket_idx = (tick * 2) / 10;
            eng_2s.push_sample(bucket_signal(bucket_idx), 2.0);
        }
        // 120 ticks * 5s = 600s
        for tick in 0..120 {
            let bucket_idx = (tick * 5) / 10;
            eng_5s.push_sample(bucket_signal(bucket_idx), 5.0);
        }

        let r2 = eng_2s.report();
        let r5 = eng_5s.report();

        assert_eq!(r2.elapsed_secs, 600);
        assert_eq!(r5.elapsed_secs, 600);
        assert_eq!(r2.comparison_lag_secs, 300);
        assert_eq!(r5.comparison_lag_secs, 300);
        assert_eq!(r2.matured_pairs, 30);
        assert_eq!(r5.matured_pairs, 30);
        assert_eq!(r2.cpu_timeline.past_actual.len(), 30);
        assert_eq!(r5.cpu_timeline.past_actual.len(), 30);

        assert!((r2.cpu_load.predicted_5m - r5.cpu_load.predicted_5m).abs() < 1e-4);
        assert!(
            (r2.cpu_temp_c.unwrap().predicted_5m - r5.cpu_temp_c.unwrap().predicted_5m).abs()
                < 1e-4
        );
        assert!((r2.ram_pct.predicted_5m - r5.ram_pct.predicted_5m).abs() < 1e-4);
        assert!((r2.soc_power_w.predicted_5m - r5.soc_power_w.predicted_5m).abs() < 1e-4);

        // Also verify irregular 3s ticks produce exact 600s / 300s lag alignment
        let mut eng_3s = ForecastEngine::new();
        for tick in 0..200 {
            let bucket_idx = (tick * 3) / 10;
            eng_3s.push_sample(bucket_signal(bucket_idx), 3.0);
        }
        let r3 = eng_3s.report();
        assert_eq!(r3.elapsed_secs, 600);
        assert_eq!(r3.comparison_lag_secs, 300);
        assert_eq!(r3.matured_pairs, 30);
    }

    #[test]
    fn test_warmup_lag_progression_and_noisy_mae_rmse_alignment() {
        let mut engine = ForecastEngine::new();

        // First 6 buckets (60s): k = 0..=5 -> no matured 60s pairs yet
        for i in 0..6 {
            engine.push_sample(sample(30.0 + (i as f32), Some(45.0), 50.0, 6.0), 10.0);
        }
        let r60 = engine.report();
        assert_eq!(r60.elapsed_secs, 60);
        assert_eq!(r60.matured_pairs, 0);
        assert_eq!(r60.comparison_lag_secs, 0);
        assert!(r60.cpu_load.mae.is_none());
        assert!(r60.cpu_load.rmse.is_none());

        // 7th bucket (70s): k = 6 -> first 60s comparison matures!
        engine.push_sample(sample(36.0, Some(46.0), 50.5, 7.0), 10.0);
        let r70 = engine.report();
        assert_eq!(r70.elapsed_secs, 70);
        assert_eq!(r70.matured_pairs, 1);
        assert_eq!(r70.comparison_lag_secs, 60);
        assert!(r70.cpu_load.mae.is_some());

        // Advance through 60 total buckets (600s = 10 min) with stepped/noisy series
        for i in 7..60 {
            let step = if i >= 35 { 25.0 } else { 0.0 };
            let wave = ((i as f32) * 0.7).sin() * 6.0;
            engine.push_sample(
                sample(
                    30.0 + step + wave,
                    Some(45.0 + step * 0.4 + wave * 0.3),
                    50.0 + (i as f32) * 0.15,
                    6.0 + step * 0.35 + wave * 0.2,
                ),
                10.0,
            );
        }

        let r600 = engine.report();
        assert_eq!(r600.elapsed_secs, 600);
        assert_eq!(r600.comparison_lag_secs, 300);
        assert_eq!(r600.matured_pairs, 30);

        let mae = r600.cpu_load.mae.expect("MAE must be computed");
        let rmse = r600.cpu_load.rmse.expect("RMSE must be computed");
        assert!(mae > 0.5, "noisy/stepped series should have MAE > 0, got {mae}");
        assert!(
            rmse + 1e-5 >= mae,
            "by Cauchy-Schwarz, RMSE ({rmse}) must be >= MAE ({mae})"
        );

        // Verify confidence corridor ordering and non-zero width on noisy series
        let tl = &r600.cpu_timeline;
        assert_eq!(tl.future_predicted.len(), 30);
        for i in 0..30 {
            assert!(tl.future_low[i] <= tl.future_predicted[i]);
            assert!(tl.future_predicted[i] <= tl.future_high[i]);
        }
        assert!(
            tl.future_high[29] - tl.future_low[29] > tl.future_high[0] - tl.future_low[0],
            "confidence corridor should widen over horizon"
        );
    }

    #[test]
    fn test_reset_and_optional_temp_absence() {
        let mut engine = ForecastEngine::new();
        for _ in 0..40 {
            engine.push_sample(sample(40.0, None, 55.0, 9.0), 10.0);
        }
        let r = engine.report();
        assert_eq!(r.elapsed_secs, 400);
        assert!(r.cpu_temp_c.is_none());
        assert!(r.temp_timeline.past_actual.is_empty());
        assert!(r.temp_timeline.future_predicted.is_empty());

        engine.reset();
        let cleared = engine.report();
        assert_eq!(cleared.elapsed_secs, 0);
        assert_eq!(cleared.comparison_lag_secs, 0);
        assert_eq!(cleared.matured_pairs, 0);
        assert!(cleared.cpu_timeline.past_actual.is_empty());
        assert!(cleared.cpu_timeline.future_predicted.is_empty());
        assert!(cleared.cpu_load.mae.is_none());
        assert!(cleared.cpu_temp_c.is_none());
    }

    #[test]
    fn test_seed_demo_from_live_produces_full_matured_comparison_and_future() {
        let live = sample(34.0, Some(51.5), 61.0, 7.8);
        let engine = ForecastEngine::seed_demo_from_live(live);
        let r = engine.report();

        assert_eq!(r.elapsed_secs, 600);
        assert_eq!(r.comparison_lag_secs, 300);
        assert_eq!(r.matured_pairs, 30);

        assert!((r.cpu_load.current - 34.0).abs() < 1e-3);
        let temp = r.cpu_temp_c.expect("temp forecast present");
        assert!((temp.current - 51.5).abs() < 1e-3);
        assert!((r.ram_pct.current - 61.0).abs() < 1e-3);
        assert!((r.soc_power_w.current - 7.8).abs() < 1e-3);

        assert!(r.cpu_load.mae.unwrap() > 0.0);
        assert!(temp.mae.unwrap() > 0.0);

        assert_eq!(r.cpu_timeline.past_actual.len(), 30);
        assert_eq!(r.cpu_timeline.past_predicted.len(), 30);
        assert!(r.cpu_timeline.past_predicted.iter().all(|p| p.is_some()));
        assert_eq!(r.cpu_timeline.future_predicted.len(), 30);
        assert_eq!(r.cpu_timeline.future_low.len(), 30);
        assert_eq!(r.cpu_timeline.future_high.len(), 30);

        assert_eq!(r.temp_timeline.past_actual.len(), 30);
        assert_eq!(r.temp_timeline.past_predicted.len(), 30);
        assert!(r.temp_timeline.past_predicted.iter().all(|p| p.is_some()));
        assert_eq!(r.temp_timeline.future_predicted.len(), 30);

        for i in 0..30 {
            assert!(r.cpu_timeline.future_low[i] <= r.cpu_timeline.future_predicted[i]);
            assert!(r.cpu_timeline.future_predicted[i] <= r.cpu_timeline.future_high[i]);
            assert!(r.temp_timeline.future_low[i] <= r.temp_timeline.future_predicted[i]);
            assert!(r.temp_timeline.future_predicted[i] <= r.temp_timeline.future_high[i]);
        }

        // Also verify seed_demo_from_live with None temp
        let no_temp_engine = ForecastEngine::seed_demo_from_live(sample(25.0, None, 45.0, 5.5));
        let rn = no_temp_engine.report();
        assert!(rn.cpu_temp_c.is_none());
        assert!(rn.temp_timeline.past_actual.is_empty());
        assert_eq!(rn.matured_pairs, 30);
    }

    #[test]
    fn test_exact_5m_prediction_recall_and_manual_mae_rmse() {
        let mut engine = ForecastEngine::new();
        let mut issued_5m_cpu: Vec<f32> = Vec::new();
        let mut issued_5m_temp: Vec<f32> = Vec::new();

        for k in 0..75 {
            let cpu = 25.0 + ((k as f32) * 0.35).sin() * 18.0 + (k as f32) * 0.2;
            let temp = 44.0 + ((k as f32) * 0.35 - 0.5).sin() * 6.0 + (k as f32) * 0.1;
            let ram = 55.0 + (k as f32) * 0.08;
            let soc = 6.5 + ((k as f32) * 0.35).sin() * 4.5 + (k as f32) * 0.06;
            engine.push_sample(sample(cpu, Some(temp), ram, soc), 10.0);

            let rep = engine.report();
            issued_5m_cpu.push(rep.cpu_load.predicted_5m);
            issued_5m_temp.push(rep.cpu_temp_c.unwrap().predicted_5m);
        }

        // At k = 74 (75 buckets committed), past window holds buckets 45..=74.
        // Each bucket `b` in 45..=74 must be matched against the exact 5m prediction issued at `b - 30` (15..=44)!
        let final_rep = engine.report();
        assert_eq!(final_rep.elapsed_secs, 750);
        assert_eq!(final_rep.comparison_lag_secs, 300);
        assert_eq!(final_rep.matured_pairs, 30);

        let mut expected_abs_sum = 0.0f64;
        let mut expected_sq_sum = 0.0f64;
        for (slot, b) in (45..75).enumerate() {
            let pred_cpu = final_rep.cpu_timeline.past_predicted[slot]
                .expect("matured slot must have prediction");
            let pred_temp = final_rep.temp_timeline.past_predicted[slot]
                .expect("matured temp slot must have prediction");
            assert!(
                (pred_cpu - issued_5m_cpu[b - 30]).abs() < 1e-5,
                "CPU bucket {b} matched {pred_cpu}, expected exact 30-bucket-earlier forecast {}",
                issued_5m_cpu[b - 30]
            );
            assert!(
                (pred_temp - issued_5m_temp[b - 30]).abs() < 1e-5,
                "Temp bucket {b} matched {pred_temp}, expected exact 30-bucket-earlier forecast {}",
                issued_5m_temp[b - 30]
            );

            let err = (final_rep.cpu_timeline.past_actual[slot] - pred_cpu) as f64;
            expected_abs_sum += err.abs();
            expected_sq_sum += err * err;
        }

        let expected_mae = (expected_abs_sum / 30.0) as f32;
        let expected_rmse = (expected_sq_sum / 30.0).sqrt() as f32;
        assert!((final_rep.cpu_load.mae.unwrap() - expected_mae).abs() < 1e-4);
        assert!((final_rep.cpu_load.rmse.unwrap() - expected_rmse).abs() < 1e-4);
    }

    #[test]
    fn test_sustained_cpu_ramp_projects_upward_without_overshoot() {
        let mut engine = ForecastEngine::new();
        for i in 0..16 {
            let cpu = 20.0 + (i as f32) * 2.0; // steady ramp 20% -> 50%
            let soc = 5.0 + (i as f32) * 0.7;
            engine.push_sample(sample(cpu, Some(42.0 + (i as f32) * 0.6), 50.0, soc), 10.0);
        }
        let r = engine.report();
        assert!(
            r.cpu_load.predicted_5m > r.cpu_load.current,
            "sustained CPU ramp should forecast higher than current ({:.2}%), got {:.2}%",
            r.cpu_load.current,
            r.cpu_load.predicted_5m
        );
        assert!(
            r.cpu_load.predicted_5m <= 100.0,
            "damped forecast must respect upper bound"
        );
    }
}
