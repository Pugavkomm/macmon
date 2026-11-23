#![allow(dead_code)]

use crate::metrics::SystemMetrics;

pub const HISTORY_CAPACITY: usize = 60;

/// Fixed-capacity ring buffer storing `f32` telemetry samples with zero heap allocations on push.
#[derive(Debug, Clone, PartialEq)]
pub struct RingBuffer<const N: usize> {
    buf: [f32; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Default for RingBuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> RingBuffer<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0.0; N],
            head: 0,
            len: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn is_full(&self) -> bool {
        self.len == N
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// Appends a single sample in O(1) without heap allocation, overwriting the oldest sample when full.
    pub fn push(&mut self, value: f32) {
        if N == 0 {
            return;
        }
        let sanitized = if value.is_finite() { value } else { 0.0 };
        self.buf[self.head] = sanitized;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    /// Returns the most recently pushed sample, if any.
    pub fn latest(&self) -> Option<f32> {
        if self.len == 0 || N == 0 {
            return None;
        }
        let idx = if self.head == 0 { N - 1 } else { self.head - 1 };
        Some(self.buf[idx])
    }

    /// Returns the oldest sample currently retained, if any.
    pub fn oldest(&self) -> Option<f32> {
        if self.len == 0 || N == 0 {
            return None;
        }
        Some(self.buf[self.start_index()])
    }

    fn start_index(&self) -> usize {
        if self.len < N {
            0
        } else {
            self.head
        }
    }

    /// Iterates samples in chronological order (oldest -> newest) without allocation.
    pub fn iter(&self) -> RingBufferIter<'_, N> {
        RingBufferIter {
            rb: self,
            front: 0,
            back: self.len,
        }
    }

    /// Copies all stored samples in chronological order (oldest -> newest) into a reusable buffer.
    pub fn copy_ordered_into(&self, out: &mut Vec<f32>) {
        out.clear();
        if self.len == 0 || N == 0 {
            return;
        }
        out.reserve(self.len);
        let start = self.start_index();
        let first_len = (N - start).min(self.len);
        out.extend_from_slice(&self.buf[start..start + first_len]);
        let rem = self.len - first_len;
        if rem > 0 {
            out.extend_from_slice(&self.buf[..rem]);
        }
    }

    /// Returns all stored samples in chronological order (oldest -> newest).
    pub fn as_ordered_vec(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.len);
        self.copy_ordered_into(&mut out);
        out
    }

    /// Returns `(min, max)` across all retained samples, or `(0.0, 0.0)` when empty.
    pub fn min_max(&self) -> (f32, f32) {
        if self.len == 0 {
            return (0.0, 0.0);
        }
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for v in self.iter() {
            if v < min_v {
                min_v = v;
            }
            if v > max_v {
                max_v = v;
            }
        }
        (min_v, max_v)
    }
}

pub struct RingBufferIter<'a, const N: usize> {
    rb: &'a RingBuffer<N>,
    front: usize,
    back: usize,
}

impl<'a, const N: usize> Iterator for RingBufferIter<'a, N> {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.front >= self.back || N == 0 {
            return None;
        }
        let idx = (self.rb.start_index() + self.front) % N;
        self.front += 1;
        Some(self.rb.buf[idx])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.back.saturating_sub(self.front);
        (rem, Some(rem))
    }
}

impl<'a, const N: usize> ExactSizeIterator for RingBufferIter<'a, N> {}

impl<'a, const N: usize> DoubleEndedIterator for RingBufferIter<'a, N> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front >= self.back || N == 0 {
            return None;
        }
        self.back -= 1;
        let idx = (self.rb.start_index() + self.back) % N;
        Some(self.rb.buf[idx])
    }
}

/// Fixed-capacity rolling history of system telemetry series (60 samples each, zero per-tick allocations).
#[derive(Debug, Clone, Default)]
pub struct MetricsHistory {
    pub cpu_load: RingBuffer<HISTORY_CAPACITY>,
    pub p_core_load: RingBuffer<HISTORY_CAPACITY>,
    pub e_core_load: RingBuffer<HISTORY_CAPACITY>,
    pub gpu_load: RingBuffer<HISTORY_CAPACITY>,
    pub cpu_temp: RingBuffer<HISTORY_CAPACITY>,
    pub gpu_temp: RingBuffer<HISTORY_CAPACITY>,
    pub ram_pct: RingBuffer<HISTORY_CAPACITY>,
    pub memory_pressure: RingBuffer<HISTORY_CAPACITY>,
    pub soc_power_w: RingBuffer<HISTORY_CAPACITY>,
    pub cpu_power_w: RingBuffer<HISTORY_CAPACITY>,
    pub gpu_power_w: RingBuffer<HISTORY_CAPACITY>,
    pub net_in_bps: RingBuffer<HISTORY_CAPACITY>,
    pub net_out_bps: RingBuffer<HISTORY_CAPACITY>,
    pub disk_read_bps: RingBuffer<HISTORY_CAPACITY>,
    pub disk_write_bps: RingBuffer<HISTORY_CAPACITY>,
}

impl MetricsHistory {
    pub const fn new() -> Self {
        Self {
            cpu_load: RingBuffer::new(),
            p_core_load: RingBuffer::new(),
            e_core_load: RingBuffer::new(),
            gpu_load: RingBuffer::new(),
            cpu_temp: RingBuffer::new(),
            gpu_temp: RingBuffer::new(),
            ram_pct: RingBuffer::new(),
            memory_pressure: RingBuffer::new(),
            soc_power_w: RingBuffer::new(),
            cpu_power_w: RingBuffer::new(),
            gpu_power_w: RingBuffer::new(),
            net_in_bps: RingBuffer::new(),
            net_out_bps: RingBuffer::new(),
            disk_read_bps: RingBuffer::new(),
            disk_write_bps: RingBuffer::new(),
        }
    }

    pub const fn len(&self) -> usize {
        self.cpu_load.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.cpu_load.is_empty()
    }

    pub fn clear(&mut self) {
        self.cpu_load.clear();
        self.p_core_load.clear();
        self.e_core_load.clear();
        self.gpu_load.clear();
        self.cpu_temp.clear();
        self.gpu_temp.clear();
        self.ram_pct.clear();
        self.memory_pressure.clear();
        self.soc_power_w.clear();
        self.cpu_power_w.clear();
        self.gpu_power_w.clear();
        self.net_in_bps.clear();
        self.net_out_bps.clear();
        self.disk_read_bps.clear();
        self.disk_write_bps.clear();
    }

    /// Records all telemetry series from `m` in O(1) with zero heap allocations.
    pub fn push(&mut self, m: &SystemMetrics) {
        self.cpu_load.push(m.cpu_load_pct);
        self.p_core_load.push(m.p_core_load_pct());
        self.e_core_load.push(m.e_core_load_pct());
        self.gpu_load.push(m.gpu_load_pct);

        if let Some(t) = m.cpu_temp.or_else(|| self.cpu_temp.latest()) {
            self.cpu_temp.push(t);
        }
        if let Some(t) = m.gpu_temp.or_else(|| self.gpu_temp.latest()) {
            self.gpu_temp.push(t);
        }

        self.ram_pct.push(m.ram_pct() as f32);
        let pressure = m
            .memory_pressure_pct
            .map(|p| p as f32)
            .or_else(|| self.memory_pressure.latest())
            .unwrap_or(0.0);
        self.memory_pressure.push(pressure);

        self.soc_power_w.push(m.soc_power_w);
        self.cpu_power_w.push(m.cpu_power_w);
        self.gpu_power_w.push(m.gpu_power_w);

        self.net_in_bps.push(m.net_in_rate() as f32);
        self.net_out_bps.push(m.net_out_rate() as f32);
        self.disk_read_bps.push(m.disk_read_rate() as f32);
        self.disk_write_bps.push(m.disk_write_rate() as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::TierInfo;

    #[test]
    fn test_ring_buffer_empty_partial_full() {
        let mut rb = RingBuffer::<4>::new();
        assert!(rb.is_empty());
        assert!(!rb.is_full());
        assert_eq!(rb.len(), 0);
        assert_eq!(rb.capacity(), 4);
        assert_eq!(rb.latest(), None);
        assert_eq!(rb.oldest(), None);
        assert_eq!(rb.as_ordered_vec(), Vec::<f32>::new());
        assert_eq!(rb.min_max(), (0.0, 0.0));

        rb.push(10.0);
        rb.push(25.0);
        assert!(!rb.is_empty());
        assert!(!rb.is_full());
        assert_eq!(rb.len(), 2);
        assert_eq!(rb.oldest(), Some(10.0));
        assert_eq!(rb.latest(), Some(25.0));
        assert_eq!(rb.as_ordered_vec(), vec![10.0, 25.0]);
        assert_eq!(rb.min_max(), (10.0, 25.0));

        rb.push(5.0);
        rb.push(40.0);
        assert!(rb.is_full());
        assert_eq!(rb.len(), 4);
        assert_eq!(rb.oldest(), Some(10.0));
        assert_eq!(rb.latest(), Some(40.0));
        assert_eq!(rb.as_ordered_vec(), vec![10.0, 25.0, 5.0, 40.0]);
        assert_eq!(rb.min_max(), (5.0, 40.0));
    }

    #[test]
    fn test_ring_buffer_wrap_around_and_ordering() {
        let mut rb = RingBuffer::<4>::new();
        for i in 1..=10 {
            rb.push(i as f32);
        }

        assert_eq!(rb.len(), 4);
        assert!(rb.is_full());
        assert_eq!(rb.oldest(), Some(7.0));
        assert_eq!(rb.latest(), Some(10.0));
        assert_eq!(rb.as_ordered_vec(), vec![7.0, 8.0, 9.0, 10.0]);
        assert_eq!(rb.iter().collect::<Vec<_>>(), vec![7.0, 8.0, 9.0, 10.0]);
        assert_eq!(rb.iter().rev().collect::<Vec<_>>(), vec![10.0, 9.0, 8.0, 7.0]);
        assert_eq!(rb.min_max(), (7.0, 10.0));

        let mut reuse = vec![99.0; 10];
        rb.copy_ordered_into(&mut reuse);
        assert_eq!(reuse, vec![7.0, 8.0, 9.0, 10.0]);

        rb.clear();
        assert!(rb.is_empty());
        assert_eq!(rb.latest(), None);
        assert_eq!(rb.as_ordered_vec(), Vec::<f32>::new());
    }

    #[test]
    fn test_ring_buffer_sanitizes_non_finite_values() {
        let mut rb = RingBuffer::<3>::new();
        rb.push(f32::NAN);
        rb.push(f32::INFINITY);
        rb.push(42.0);
        assert_eq!(rb.as_ordered_vec(), vec![0.0, 0.0, 42.0]);
        assert_eq!(rb.min_max(), (0.0, 42.0));
    }

    #[test]
    fn test_metrics_history_push_and_capacity_bound() {
        let mut history = MetricsHistory::new();
        assert!(history.is_empty());
        assert_eq!(history.len(), 0);

        for i in 0..75u64 {
            let m = SystemMetrics {
                cpu_load_pct: (i % 100) as f32,
                tiers: vec![
                    TierInfo {
                        label: "E".into(),
                        freq_mhz: 2400,
                        load_pct: 15.0 + (i % 10) as f32,
                        cores: vec![],
                    },
                    TierInfo {
                        label: "P".into(),
                        freq_mhz: 3800,
                        load_pct: 35.0 + (i % 20) as f32,
                        cores: vec![],
                    },
                ],
                gpu_load_pct: 22.5,
                cpu_temp: Some(40.0 + (i % 15) as f32),
                gpu_temp: Some(36.0 + (i % 10) as f32),
                ram_used_bytes: 8 * 1024 * 1024 * 1024,
                ram_total_bytes: 16 * 1024 * 1024 * 1024,
                memory_pressure_pct: Some(28),
                soc_power_w: 7.5,
                cpu_power_w: 4.2,
                gpu_power_w: 1.8,
                net_in_bytes_per_sec: Some(1024 * i),
                net_out_bytes_per_sec: Some(512 * i),
                disk_read_bytes_per_sec: Some(2048 * i),
                disk_write_bytes_per_sec: Some(256 * i),
                ..Default::default()
            };
            history.push(&m);
        }

        assert_eq!(history.len(), HISTORY_CAPACITY);
        assert_eq!(history.cpu_load.len(), HISTORY_CAPACITY);
        assert_eq!(history.cpu_load.oldest(), Some(15.0));
        assert_eq!(history.cpu_load.latest(), Some(74.0));
        assert_eq!(history.p_core_load.latest(), Some(35.0 + (74 % 20) as f32));
        assert_eq!(history.e_core_load.latest(), Some(15.0 + (74 % 10) as f32));
        assert_eq!(history.gpu_load.latest(), Some(22.5));
        assert_eq!(history.cpu_temp.latest(), Some(40.0 + (74 % 15) as f32));
        assert_eq!(history.gpu_temp.latest(), Some(36.0 + (74 % 10) as f32));
        assert!((history.ram_pct.latest().unwrap() - 50.0).abs() < 0.01);
        assert_eq!(history.memory_pressure.latest(), Some(28.0));
        assert_eq!(history.soc_power_w.latest(), Some(7.5));
        assert_eq!(history.cpu_power_w.latest(), Some(4.2));
        assert_eq!(history.gpu_power_w.latest(), Some(1.8));
        assert_eq!(history.net_in_bps.latest(), Some((1024 * 74) as f32));
        assert_eq!(history.net_out_bps.latest(), Some((512 * 74) as f32));
        assert_eq!(history.disk_read_bps.latest(), Some((2048 * 74) as f32));
        assert_eq!(history.disk_write_bps.latest(), Some((256 * 74) as f32));
    }

    #[test]
    fn test_metrics_history_optional_temp_behavior() {
        let mut history = MetricsHistory::new();
        let no_temp = SystemMetrics::default();
        history.push(&no_temp);
        assert!(history.cpu_temp.is_empty());
        assert!(history.gpu_temp.is_empty());

        let with_temp = SystemMetrics {
            cpu_temp: Some(48.0),
            gpu_temp: Some(41.0),
            ..Default::default()
        };
        history.push(&with_temp);
        assert_eq!(history.cpu_temp.as_ordered_vec(), vec![48.0]);
        assert_eq!(history.gpu_temp.as_ordered_vec(), vec![41.0]);

        // Transient missing temp holds previous value instead of dropping to 0°C
        history.push(&no_temp);
        assert_eq!(history.cpu_temp.as_ordered_vec(), vec![48.0, 48.0]);
        assert_eq!(history.gpu_temp.as_ordered_vec(), vec![41.0, 41.0]);
    }
}
