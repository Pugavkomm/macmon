use std::ffi::c_void;
use std::process::Command;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct VmStatistics64 {
    pub free_count: u32,
    pub active_count: u32,
    pub inactive_count: u32,
    pub wire_count: u32,
    pub zero_fill_count: u64,
    pub reactivations: u64,
    pub pageins: u64,
    pub pageouts: u64,
    pub faults: u64,
    pub cow_faults: u64,
    pub lookups: u64,
    pub hits: u64,
    pub purges: u64,
    pub purgeable_count: u32,
    pub speculative_count: u32,
    pub decompressions: u64,
    pub compressions: u64,
    pub swapins: u64,
    pub swapouts: u64,
    pub compressor_page_count: u32,
    pub throttled_count: u32,
    pub external_page_count: u32,
    pub internal_page_count: u32,
    pub total_uncompressed_pages_in_compressor: u64,
}

unsafe extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics64(
        host: u32,
        flavor: i32,
        host_info_out: *mut c_void,
        host_info_out_count: *mut u32,
    ) -> i32;
}

pub fn get_vm_stats() -> Option<VmStatistics64> {
    unsafe {
        let host = mach_host_self();
        let mut stats: VmStatistics64 = std::mem::zeroed();
        let mut count = (std::mem::size_of::<VmStatistics64>() / std::mem::size_of::<i32>()) as u32;
        let ret = host_statistics64(
            host,
            4, // HOST_VM_INFO64
            &mut stats as *mut _ as *mut c_void,
            &mut count,
        );
        if ret == 0 {
            Some(stats)
        } else {
            None
        }
    }
}

fn page_size() -> u64 {
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if ps > 0 {
        ps as u64
    } else {
        #[cfg(target_arch = "x86_64")]
        {
            4096
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            16384
        }
    }
}

pub fn get_free_bytes() -> u64 {
    let ps = page_size();
    if let Some(s) = get_vm_stats() {
        (s.free_count as u64 + s.speculative_count as u64) * ps
    } else {
        0
    }
}

/// Purges inactive memory and disk cache.
/// Returns the amount of freed memory in bytes.
pub fn purge_memory() -> u64 {
    let ps = page_size();
    let page_step = ps as usize;

    let before_free = get_free_bytes();

    // 1. Also attempt the system purge command in case it's permitted
    let _ = Command::new("purge").output();

    // 2. User-space cache eviction via direct kernel mmap:
    let (inactive_bytes, purgeable_bytes) = if let Some(s) = get_vm_stats() {
        (
            s.inactive_count as u64 * ps,
            s.purgeable_count as u64 * ps,
        )
    } else {
        (1024 * 1024 * 1024, 512 * 1024 * 1024)
    };

    let reclaimable = inactive_bytes + purgeable_bytes;
    // Target 70% of reclaimable memory, clamped between 512MB and 3.5GB
    let target_bytes = ((reclaimable as f64 * 0.70) as usize)
        .clamp(512 * 1024 * 1024, 3584 * 1024 * 1024);

    unsafe {
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            target_bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        );

        if ptr != libc::MAP_FAILED {
            let slice = std::slice::from_raw_parts_mut(ptr as *mut u8, target_bytes);
            // Touch every VM page so physical pages are allocated by kernel VM
            for i in (0..target_bytes).step_by(page_step) {
                slice[i] = 1;
            }

            // Immediately unmap directly back to kernel free pool
            libc::munmap(ptr, target_bytes);
        }
    }

    // Give kernel VM a brief moment to update counters
    std::thread::sleep(std::time::Duration::from_millis(150));

    let after_free = get_free_bytes();
    after_free.saturating_sub(before_free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_page_size() {
        let ps = page_size();
        assert!(ps >= 4096 && ps.is_power_of_two(), "unexpected page size: {ps}");
    }
}
