use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{GetLastError, ERROR_BAD_LENGTH};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, QueryWorkingSet, PROCESS_MEMORY_COUNTERS_EX,
    PSAPI_WORKING_SET_INFORMATION,
};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::Threading::GetCurrentProcess;

#[derive(Default)]
pub struct ResourceTracker {
    pub d3d_devices: AtomicUsize,
    pub d2d_devices: AtomicUsize,
    pub dxgi_duplications: AtomicUsize,
    pub swapchains: AtomicUsize,
}

impl ResourceTracker {
    pub fn snapshot(&self) -> (usize, usize, usize, usize) {
        (
            self.d3d_devices.load(Ordering::SeqCst),
            self.d2d_devices.load(Ordering::SeqCst),
            self.dxgi_duplications.load(Ordering::SeqCst),
            self.swapchains.load(Ordering::SeqCst),
        )
    }

    pub fn all_zero(&self) -> bool {
        self.snapshot() == (0, 0, 0, 0)
    }

    pub fn summary(&self) -> String {
        let (d3d, d2d, dup, sc) = self.snapshot();
        format!("{d3d}/{d2d}/{dup}/{sc}")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MemorySnapshot {
    pub working_set_bytes: u64,
    pub private_working_set_bytes: u64,
    pub private_commit_bytes: u64,
}

impl MemorySnapshot {
    pub fn working_set_mb(self) -> f64 {
        self.working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn private_working_set_mb(self) -> f64 {
        self.private_working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn private_commit_mb(self) -> f64 {
        self.private_commit_bytes as f64 / (1024.0 * 1024.0)
    }
}

pub fn capture_memory_snapshot() -> windows::core::Result<MemorySnapshot> {
    let process = unsafe { GetCurrentProcess() };

    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe {
        GetProcessMemoryInfo(
            process,
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )?;
    }

    let mut sys_info = SYSTEM_INFO::default();
    unsafe {
        GetSystemInfo(&mut sys_info);
    }
    let page_size = u64::from(sys_info.dwPageSize.max(4096));

    let private_working_set_bytes = query_private_ws_bytes(process, page_size)?;

    Ok(MemorySnapshot {
        working_set_bytes: counters.WorkingSetSize as u64,
        private_working_set_bytes,
        private_commit_bytes: counters.PrivateUsage as u64,
    })
}

fn query_private_ws_bytes(
    process: windows::Win32::Foundation::HANDLE,
    page_size: u64,
) -> windows::core::Result<u64> {
    let mut cap_usize = 8192usize;
    loop {
        let mut buf: Vec<usize> = vec![0usize; cap_usize];
        let buf_bytes = (buf.len() * size_of::<usize>()) as u32;
        let ok = unsafe { QueryWorkingSet(process, buf.as_mut_ptr().cast::<c_void>(), buf_bytes) };
        match ok {
            Ok(()) => {
                let info = unsafe { &*(buf.as_ptr().cast::<PSAPI_WORKING_SET_INFORMATION>()) };
                let entries = info.NumberOfEntries;
                let block_ptr = info.WorkingSetInfo.as_ptr();
                let mut private_pages: u64 = 0;
                for idx in 0..entries {
                    let block = unsafe { *block_ptr.add(idx) };
                    // PSAPI_WORKING_SET_BLOCK: Protection(5) + ShareCount(3) -> Shared is bit 8
                    let is_shared = (unsafe { block.Flags } & (1usize << 8)) != 0;
                    if !is_shared {
                        private_pages += 1;
                    }
                }
                return Ok(private_pages * page_size);
            }
            Err(err) => {
                let win_err = unsafe { GetLastError() };
                if win_err == ERROR_BAD_LENGTH && cap_usize < 4 * 1024 * 1024 {
                    cap_usize *= 2;
                    continue;
                }
                return Err(err);
            }
        }
    }
}
