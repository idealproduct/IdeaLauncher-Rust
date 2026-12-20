/// Two I/O workers per available CPU, bounded by RAM (2 per GiB) and 36.
pub fn recommend_concurrency(cores: usize, memory_bytes: u64) -> usize {
    let cpu = cores.max(1) * 2;
    let memory = ((memory_bytes / (1024 * 1024 * 1024)) as usize * 2).max(1);
    36.min(cpu).min(memory)
}

pub fn recommended_concurrency() -> usize {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    recommend_concurrency(cores, total_memory())
}

/// Physical memory in bytes.
#[cfg(windows)]
pub fn total_memory() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            return status.ullTotalPhys;
        }
    }
    8 * 1024 * 1024 * 1024
}

#[cfg(not(windows))]
pub fn total_memory() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|kb| kb.parse::<u64>().ok())
        })
        .map(|kb| kb * 1024)
        .unwrap_or(8 * 1024 * 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds() {
        assert_eq!(recommend_concurrency(4, 16 << 30), 8);
        assert_eq!(recommend_concurrency(64, 64 << 30), 36);
        assert_eq!(recommend_concurrency(8, 2 << 30), 4);
        assert_eq!(recommend_concurrency(0, 0), 1);
    }
}
