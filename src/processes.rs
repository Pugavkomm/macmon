//! Lazy sudoless macOS top-process CPU & RAM sampler using `libproc` and Mach timebase.
//!
//! Designed for zero idle background cost: only invoked while the dropdown menu is open
//! (or on explicit `--once` CLI requests), and releases tracked PID history on menu close.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const PROC_PIDTASKINFO: c_int = 4;
const RUSAGE_INFO_V4: c_int = 4;

/// Exact layout of `struct proc_taskinfo` from macOS SDK `<sys/proc_info.h>`.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcTaskInfo {
    pti_virtual_size: u64,
    pti_resident_size: u64,
    pti_total_user: u64,
    pti_total_system: u64,
    pti_threads_user: u64,
    pti_threads_system: u64,
    pti_policy: i32,
    pti_faults: i32,
    pti_pageins: i32,
    pti_cow_faults: i32,
    pti_messages_sent: i32,
    pti_messages_received: i32,
    pti_syscalls_mach: i32,
    pti_syscalls_unix: i32,
    pti_csw: i32,
    pti_threadnum: i32,
    pti_numrunning: i32,
    pti_priority: i32,
}

const _: () = assert!(std::mem::size_of::<ProcTaskInfo>() == 96);

/// Exact layout of `struct rusage_info_v4` from macOS SDK `<sys/resource.h>` (16-byte UUID + 35 x u64).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct RusageInfoV4 {
    pub ri_uuid: [u8; 16],
    pub ri_user_time: u64,
    pub ri_system_time: u64,
    pub ri_pkg_idle_wkups: u64,
    pub ri_interrupt_wkups: u64,
    pub ri_pageins: u64,
    pub ri_wired_size: u64,
    pub ri_resident_size: u64,
    pub ri_phys_footprint: u64,
    pub ri_proc_start_abstime: u64,
    pub ri_proc_exit_abstime: u64,
    pub ri_child_user_time: u64,
    pub ri_child_system_time: u64,
    pub ri_child_pkg_idle_wkups: u64,
    pub ri_child_interrupt_wkups: u64,
    pub ri_child_pageins: u64,
    pub ri_child_elapsed_abstime: u64,
    pub ri_diskio_bytesread: u64,
    pub ri_diskio_byteswritten: u64,
    pub ri_cpu_time_qos_default: u64,
    pub ri_cpu_time_qos_maintenance: u64,
    pub ri_cpu_time_qos_background: u64,
    pub ri_cpu_time_qos_utility: u64,
    pub ri_cpu_time_qos_legacy: u64,
    pub ri_cpu_time_qos_user_initiated: u64,
    pub ri_cpu_time_qos_user_interactive: u64,
    pub ri_billed_system_time: u64,
    pub ri_serviced_system_time: u64,
    pub ri_logical_writes: u64,
    pub ri_lifetime_max_phys_footprint: u64,
    pub ri_instructions: u64,
    pub ri_cycles: u64,
    pub ri_billed_energy: u64,
    pub ri_serviced_energy: u64,
    pub ri_interval_max_phys_footprint: u64,
    pub ri_runnable_time: u64,
}

const _: () = assert!(std::mem::size_of::<RusageInfoV4>() == 296);

impl Default for RusageInfoV4 {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn proc_pidinfo(
        pid: c_int,
        flavor: c_int,
        arg: u64,
        buffer: *mut c_void,
        buffersize: c_int,
    ) -> c_int;
    fn proc_name(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
}

/// Enumerates all system PIDs into `scratch` and returns the PID count.
///
/// Note: on Darwin `proc_listallpids(buf, bufsize)` returns the **number of PIDs**,
/// NOT byte count (unlike `proc_listpids`). Dividing by `sizeof(i32)` would drop 75% of processes!
pub fn list_all_pids(scratch: &mut Vec<i32>) -> usize {
    let count_hint = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if count_hint <= 0 {
        return 0;
    }
    let cap = (count_hint as usize).saturating_add(128);
    scratch.resize(cap, 0);
    let pids_returned = unsafe {
        proc_listallpids(
            scratch.as_mut_ptr() as *mut c_void,
            (scratch.len() * std::mem::size_of::<i32>()) as c_int,
        )
    };
    if pids_returned <= 0 {
        return 0;
    }
    (pids_returned as usize).min(scratch.len())
}

/// Reads `rusage_info_v4` (`ri_phys_footprint`, CPU QoS times, wakeups, disk I/O) for `pid`.
#[inline]
pub(crate) fn read_rusage_v4(pid: i32) -> Option<RusageInfoV4> {
    if pid <= 0 {
        return None;
    }
    let mut ru = RusageInfoV4::default();
    let rc = unsafe {
        proc_pid_rusage(pid, RUSAGE_INFO_V4, &mut ru as *mut RusageInfoV4 as *mut c_void)
    };
    if rc == 0 {
        Some(ru)
    } else {
        None
    }
}

pub fn timebase_ratio() -> (u64, u64) {
    static RATIO: OnceLock<(u64, u64)> = OnceLock::new();
    *RATIO.get_or_init(|| unsafe {
        let mut tb = MachTimebaseInfo { numer: 1, denom: 1 };
        if mach_timebase_info(&mut tb) == 0 && tb.denom > 0 {
            (tb.numer as u64, tb.denom as u64)
        } else {
            (1, 1)
        }
    })
}

/// Converts Mach absolute CPU ticks (`pti_total_user + pti_total_system`) to nanoseconds.
#[inline]
pub fn ticks_to_ns(ticks: u64, numer: u64, denom: u64) -> u64 {
    if denom == 0 {
        return ticks;
    }
    ((ticks as u128 * numer as u128) / denom as u128) as u64
}

/// Formats resident memory bytes compactly (`"2.4G"`, `"420M"`, `"12M"`).
pub fn format_mem_compact(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1}G", b / GB)
    } else if b >= MB {
        format!("{:.0}M", (b / MB).round())
    } else if bytes >= 1024 {
        format!("{}K", bytes / 1024)
    } else {
        format!("{}B", bytes)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessInfo {
    pub pid: i32,
    pub name: String,
    pub cpu_pct: f32,
    pub mem_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TopProcesses {
    pub top_cpu: Vec<ProcessInfo>,
    pub top_ram: Vec<ProcessInfo>,
    pub cpu_ready: bool,
}

#[derive(Clone, Copy)]
struct RawPidSample {
    pid: i32,
    cpu_pct: f32,
    mem_bytes: u64,
}

/// Selects the top `limit` CPU and top `limit` RAM entries from raw samples.
fn select_top_entries(
    entries: &[RawPidSample],
    limit: usize,
    cpu_ready: bool,
) -> (Vec<RawPidSample>, Vec<RawPidSample>) {
    if limit == 0 || entries.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut by_ram = entries.to_vec();
    by_ram.sort_by(|a, b| b.mem_bytes.cmp(&a.mem_bytes).then_with(|| a.pid.cmp(&b.pid)));
    by_ram.truncate(limit);

    let by_cpu = if cpu_ready {
        let mut cpu_list = entries.to_vec();
        cpu_list.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.mem_bytes.cmp(&a.mem_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        cpu_list.truncate(limit);
        cpu_list
    } else {
        Vec::new()
    };

    (by_cpu, by_ram)
}

pub fn resolve_process_name(pid: i32) -> String {
    if pid <= 0 {
        return "kernel_task".to_string();
    }

    // First try full executable path (`proc_pidpath`) so names >15 chars aren't truncated.
    let mut path_buf = [0u8; 1024];
    let path_len = unsafe {
        proc_pidpath(
            pid,
            path_buf.as_mut_ptr() as *mut c_void,
            path_buf.len() as u32,
        )
    };
    if path_len > 0 {
        let slice = &path_buf[..(path_len as usize).min(path_buf.len() - 1)];
        if let Ok(path_str) = std::str::from_utf8(slice) {
            let trimmed = path_str.trim_end_matches('\0');
            if let Some(base) = trimmed.rsplit('/').next() {
                if !base.is_empty() {
                    return base.to_string();
                }
            }
        }
    }

    // Fallback to `proc_name`
    let mut name_buf = [0u8; 128];
    let name_len = unsafe {
        proc_name(
            pid,
            name_buf.as_mut_ptr() as *mut c_void,
            name_buf.len() as u32,
        )
    };
    if name_len > 0 {
        if let Ok(cstr) = unsafe { CStr::from_ptr(name_buf.as_ptr() as *const c_char) }.to_str() {
            if !cstr.is_empty() {
                return cstr.to_string();
            }
        }
    }

    format!("pid {}", pid)
}

/// Stateful lazy process sampler computing CPU% deltas between open-menu ticks.
pub struct ProcessSampler {
    prev_cpu_ns: HashMap<i32, u64>,
    last_sample_at: Option<Instant>,
    pid_scratch: Vec<i32>,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    pub fn new() -> Self {
        Self {
            prev_cpu_ns: HashMap::new(),
            last_sample_at: None,
            pid_scratch: Vec::with_capacity(512),
        }
    }

    /// Returns `true` when there is no recent baseline (first open or stale > 10s).
    pub fn is_cold(&self) -> bool {
        self.last_sample_at
            .map_or(true, |t| t.elapsed() > Duration::from_secs(10))
    }

    /// Releases tracked PID CPU history when the dropdown closes.
    pub fn clear(&mut self) {
        self.prev_cpu_ns.clear();
        self.last_sample_at = None;
    }

    /// Takes an instant process sample; resolves names ONLY for the top `limit` winners.
    pub fn sample(&mut self, limit: usize) -> TopProcesses {
        let now = Instant::now();
        let elapsed_ns = self
            .last_sample_at
            .map(|prev| now.saturating_duration_since(prev).as_nanos())
            .filter(|&ns| ns >= 50_000_000 && ns <= 15_000_000_000);
        let cpu_ready = elapsed_ns.is_some() && !self.prev_cpu_ns.is_empty();

        // 1. Enumerate all PIDs (`proc_listallpids` returns PID count, not bytes)
        let pid_count = list_all_pids(&mut self.pid_scratch);
        if pid_count == 0 {
            return TopProcesses::default();
        }

        let (numer, denom) = timebase_ratio();
        let mut next_cpu_ns = HashMap::with_capacity(pid_count);
        let mut raw_samples = Vec::with_capacity(pid_count);
        let info_size = std::mem::size_of::<ProcTaskInfo>() as c_int;

        for idx in 0..pid_count {
            let pid = self.pid_scratch[idx];
            if pid <= 0 {
                continue;
            }
            let (total_ticks, mem_bytes) = if let Some(ru) = read_rusage_v4(pid) {
                let ticks = ru.ri_user_time.saturating_add(ru.ri_system_time);
                let mem = if ru.ri_phys_footprint > 0 {
                    ru.ri_phys_footprint
                } else {
                    ru.ri_resident_size
                };
                (ticks, mem)
            } else {
                let mut info = ProcTaskInfo::default();
                let ret = unsafe {
                    proc_pidinfo(
                        pid,
                        PROC_PIDTASKINFO,
                        0,
                        &mut info as *mut ProcTaskInfo as *mut c_void,
                        info_size,
                    )
                };
                if ret < info_size {
                    continue;
                }
                (
                    info.pti_total_user.saturating_add(info.pti_total_system),
                    info.pti_resident_size,
                )
            };

            let total_ns = ticks_to_ns(total_ticks, numer, denom);
            next_cpu_ns.insert(pid, total_ns);

            let cpu_pct = match (elapsed_ns, self.prev_cpu_ns.get(&pid)) {
                (Some(el_ns), Some(&prev_ns)) if el_ns > 0 => {
                    let delta = total_ns.saturating_sub(prev_ns);
                    ((delta as f64 / el_ns as f64) * 100.0) as f32
                }
                _ => 0.0,
            };

            raw_samples.push(RawPidSample {
                pid,
                cpu_pct,
                mem_bytes,
            });
        }

        self.prev_cpu_ns = next_cpu_ns;
        self.last_sample_at = Some(now);

        let (top_cpu_raw, top_ram_raw) = select_top_entries(&raw_samples, limit, cpu_ready);

        // 2. Resolve process names ONLY for top `limit` CPU + top `limit` RAM winners
        let mut name_cache: HashMap<i32, String> = HashMap::with_capacity(limit * 2);
        let mut resolve_cached = |pid: i32| -> String {
            if let Some(existing) = name_cache.get(&pid) {
                return existing.clone();
            }
            let name = resolve_process_name(pid);
            name_cache.insert(pid, name.clone());
            name
        };

        let top_cpu = top_cpu_raw
            .into_iter()
            .map(|r| ProcessInfo {
                pid: r.pid,
                name: resolve_cached(r.pid),
                cpu_pct: r.cpu_pct,
                mem_bytes: r.mem_bytes,
            })
            .collect();

        let top_ram = top_ram_raw
            .into_iter()
            .map(|r| ProcessInfo {
                pid: r.pid,
                name: resolve_cached(r.pid),
                cpu_pct: r.cpu_pct,
                mem_bytes: r.mem_bytes,
            })
            .collect();

        TopProcesses {
            top_cpu,
            top_ram,
            cpu_ready,
        }
    }

    /// Collects a blocking delta sample (useful for `--once` CLI).
    pub fn sample_blocking(&mut self, warmup_ms: u64, limit: usize) -> TopProcesses {
        let _ = self.sample(limit);
        if warmup_ms > 0 {
            std::thread::sleep(Duration::from_millis(warmup_ms));
        }
        self.sample(limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proc_task_info_size_matches_sdk() {
        assert_eq!(std::mem::size_of::<ProcTaskInfo>(), 96);
    }

    #[test]
    fn test_ticks_to_ns_apple_silicon_and_intel() {
        // Apple Silicon mach timebase: 125 / 3 (~41.666 ns/tick)
        assert_eq!(ticks_to_ns(300, 125, 3), 12_500);
        // Intel x86_64 mach timebase: 1 / 1
        assert_eq!(ticks_to_ns(12_500, 1, 1), 12_500);
    }

    #[test]
    fn test_select_top_entries_sorting_and_truncation() {
        let input = vec![
            RawPidSample { pid: 10, cpu_pct: 5.0, mem_bytes: 500_000_000 },
            RawPidSample { pid: 20, cpu_pct: 82.5, mem_bytes: 120_000_000 },
            RawPidSample { pid: 30, cpu_pct: 14.0, mem_bytes: 1_900_000_000 },
            RawPidSample { pid: 40, cpu_pct: 41.0, mem_bytes: 300_000_000 },
        ];

        let (cpu_cold, ram_cold) = select_top_entries(&input, 2, false);
        assert!(cpu_cold.is_empty());
        assert_eq!(ram_cold.len(), 2);
        assert_eq!(ram_cold[0].pid, 30);
        assert_eq!(ram_cold[1].pid, 10);

        let (cpu_warm, ram_warm) = select_top_entries(&input, 3, true);
        assert_eq!(cpu_warm.len(), 3);
        assert_eq!(cpu_warm[0].pid, 20);
        assert_eq!(cpu_warm[1].pid, 40);
        assert_eq!(cpu_warm[2].pid, 30);
        assert_eq!(ram_warm[0].pid, 30);
    }

    #[test]
    fn test_format_mem_compact() {
        assert_eq!(format_mem_compact(2_500_000_000), "2.3G");
        assert_eq!(format_mem_compact(420 * 1024 * 1024), "420M");
        assert_eq!(format_mem_compact(12 * 1024 * 1024), "12M");
        assert_eq!(format_mem_compact(512 * 1024), "512K");
    }

    #[test]
    fn test_process_sampler_lifecycle_and_live_ram() {
        let mut sampler = ProcessSampler::new();
        assert!(sampler.is_cold());

        let first = sampler.sample(5);
        assert!(!first.cpu_ready);
        assert!(!first.top_ram.is_empty(), "live process sampler should list processes");
        assert!(!sampler.is_cold());

        std::thread::sleep(Duration::from_millis(80));
        let second = sampler.sample(5);
        assert!(second.cpu_ready);
        assert!(!second.top_cpu.is_empty());
        assert!(!second.top_ram.is_empty());

        sampler.clear();
        assert!(sampler.is_cold());
    }

    #[test]
    fn test_list_all_pids_returns_full_count_without_quarter_truncation() {
        let hint = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        assert!(hint > 10, "expected >10 system PIDs, got {hint}");
        let mut scratch = Vec::new();
        let count = list_all_pids(&mut scratch);
        assert!(
            count * 4 >= (hint as usize) * 3,
            "list_all_pids truncated list: count={count}, hint={hint}"
        );
        let my_pid = std::process::id() as i32;
        assert!(
            scratch[..count].contains(&my_pid),
            "expected current PID {my_pid} in list_all_pids output"
        );
        assert_eq!(std::mem::size_of::<RusageInfoV4>(), 296);
    }
}
