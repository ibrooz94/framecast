//! Small OS helpers: hidden child windows, CPU priority, machine size.

use tokio::process::Command;

/// On Windows: never show a console window for child processes, and optionally
/// run them at below-normal priority so the computer stays responsive.
#[allow(unused_variables)]
pub fn hide_window_and_priority(cmd: &mut Command, low_priority: bool) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        let mut flags = CREATE_NO_WINDOW;
        if low_priority {
            flags |= BELOW_NORMAL_PRIORITY_CLASS;
        }
        cmd.creation_flags(flags);
    }
    #[cfg(unix)]
    if low_priority {
        // SAFETY: setpriority is async-signal-safe; only touches the forked child.
        unsafe {
            cmd.pre_exec(|| {
                libc_nice();
                Ok(())
            });
        }
    }
}

#[cfg(unix)]
fn libc_nice() {
    extern "C" {
        fn nice(inc: i32) -> i32;
    }
    unsafe {
        nice(10);
    }
}

/// Logical CPU count.
pub fn cpu_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2)
}

/// Total physical memory in MiB, if it can be determined.
pub fn total_memory_mb() -> Option<u64> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            memory_load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page_file: u64,
            avail_page_file: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended_virtual: u64,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
        }
        let mut m: MemoryStatusEx = unsafe { std::mem::zeroed() };
        m.length = std::mem::size_of::<MemoryStatusEx>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 {
            return Some(m.total_phys / (1024 * 1024));
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = s.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb / 1024)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// A machine with ≤2 cores or <4 GB RAM is treated as "low resources".
pub fn is_low_resource_machine() -> bool {
    cpu_count() <= 2 || total_memory_mb().is_some_and(|m| m < 4096)
}
