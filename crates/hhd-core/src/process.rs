//! Process-memory source for the RAM editor: a sparse region map over
//! the target's virtual address space (offsets are virtual addresses,
//! like HxD). Reads are page-cached; `refresh` drops the cache so
//! external changes become visible (HxD re-reads on F5, never
//! auto-refreshes). Windows: `VirtualQueryEx` + `ReadProcessMemory` /
//! `WriteProcessMemory`. Linux: `/proc/<pid>/maps` + `/proc/<pid>/mem`
//! (opening a foreign process needs ptrace attach, which we hold for
//! the source's lifetime — the target stays stopped, gdb-style).

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};

pub const USER_VA_LEN: u64 = 1 << 47;
const PAGE: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessRegion {
    pub base: u64,
    pub end: u64,
    pub readable: bool,
    pub writable: bool,
    /// Committed/mapped (vs free space). The sections picker lists
    /// committed regions only.
    pub committed: bool,
}

/// (pid, exe name) for every process the platform can enumerate,
/// sorted by pid descending (newest processes first in pickers).
pub fn list_processes() -> Vec<(u32, String)> {
    let mut v = imp::list_processes();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v
}

/// Readable regions of a process (the mappable sections offered
/// by the section-selective RAM picker), in address order.
/// Opens the process briefly (attach/detach on Linux) and drops it.
pub fn list_ram_sections(pid: u32, name: &str) -> io::Result<Vec<ProcessRegion>> {
    let src = ProcessSource::open(pid, name.to_string())?;
    Ok(src
        .regions()
        .iter()
        .filter(|r| r.readable)
        .cloned()
        .collect())
}

pub struct ProcessSource {
    pid: u32,
    name: String,
    regions: Vec<ProcessRegion>,
    cache: Mutex<HashMap<u64, Arc<Vec<u8>>>>,
    #[cfg(windows)]
    handle: imp::Handle,
    #[cfg(target_os = "linux")]
    mem: Mutex<Option<std::fs::File>>,
    #[cfg(target_os = "linux")]
    attached: std::sync::atomic::AtomicBool,
}

impl ProcessSource {
    pub fn open(pid: u32, name: String) -> io::Result<Self> {
        imp::open(pid, name)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn exe_name(&self) -> &str {
        &self.name
    }

    pub fn regions(&self) -> &[ProcessRegion] {
        &self.regions
    }

    pub fn refresh(&self) {
        self.cache.lock().unwrap().clear();
        imp::refresh(self);
    }

    pub fn is_alive(&self) -> bool {
        imp::is_alive(self)
    }

    fn region_at(&self, addr: u64) -> Option<&ProcessRegion> {
        let idx = self.regions.partition_point(|r| r.base <= addr);
        if idx == 0 {
            return None;
        }
        let r = &self.regions[idx - 1];
        if addr < r.end {
            Some(r)
        } else {
            None
        }
    }

    fn get_page(&self, page: u64) -> Arc<Vec<u8>> {
        {
            let cache = self.cache.lock().unwrap();
            if let Some(p) = cache.get(&page) {
                return Arc::clone(p);
            }
        }
        let mut buf = vec![0u8; PAGE as usize];
        let ok = imp::read_memory(self, page * PAGE, &mut buf).is_ok();
        let arc = Arc::new(buf);
        if ok {
            self.cache.lock().unwrap().insert(page, Arc::clone(&arc));
        }
        arc
    }

    pub fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut done = 0usize;
        while done < buf.len() {
            let va = pos + done as u64;
            if va >= USER_VA_LEN {
                break;
            }
            let page = va / PAGE;
            let off = (va % PAGE) as usize;
            let n = (buf.len() - done).min(PAGE as usize - off);
            let data = self.get_page(page);
            buf[done..done + n].copy_from_slice(&data[off..off + n]);
            done += n;
        }
        Ok(done)
    }

    pub fn write_at(&self, pos: u64, buf: &[u8]) -> io::Result<usize> {
        let mut done = 0usize;
        while done < buf.len() {
            let va = pos + done as u64;
            let writable = self
                .region_at(va)
                .map(|r| r.writable)
                .unwrap_or(false);
            if !writable {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("memory at {va:#x} is not writable"),
                ));
            }
            let page = va / PAGE;
            let off = (va % PAGE) as usize;
            let n = (buf.len() - done).min(PAGE as usize - off);
            imp::write_memory(self, va, &buf[done..done + n])?;
            self.cache.lock().unwrap().remove(&page);
            done += n;
        }
        Ok(done)
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn coalesce(mut regions: Vec<ProcessRegion>) -> Vec<ProcessRegion> {
    regions.sort_by_key(|r| r.base);
    let mut out: Vec<ProcessRegion> = Vec::with_capacity(regions.len());
    for r in regions {
        if let Some(last) = out.last_mut() {
            let last: &mut ProcessRegion = last;
            if last.end == r.base
                && last.readable == r.readable
                && last.committed == r.committed
                && last.writable == r.writable
            {
                last.end = r.end;
                continue;
            }
        }
        out.push(r);
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::mem::zeroed;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn ReadProcessMemory(
            h: *mut c_void,
            base: *const c_void,
            buf: *mut c_void,
            size: usize,
            read: *mut usize,
        ) -> i32;
        fn WriteProcessMemory(
            h: *mut c_void,
            base: *const c_void,
            buf: *const c_void,
            size: usize,
            written: *mut usize,
        ) -> i32;
        fn VirtualQueryEx(
            h: *mut c_void,
            addr: *const c_void,
            info: *mut Mbi64,
            len: usize,
        ) -> usize;
        fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snap: *mut c_void, entry: *mut ProcEntry32W) -> i32;
        fn Process32NextW(snap: *mut c_void, entry: *mut ProcEntry32W) -> i32;
        fn GetLastError() -> u32;
    }

    #[repr(C)]
    struct Mbi64 {
        base_address: usize,
        allocation_base: usize,
        allocation_protect: u32,
        partition_id: u16,
        _pad1: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        _pad2: u32,
    }

    #[repr(C)]
    struct ProcEntry32W {
        size: u32,
        usage: u32,
        pid: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_pid: u32,
        pri_class_base: i32,
        flags: u32,
        exe_file: [u16; 260],
    }

    pub struct Handle(pub *mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }
    unsafe impl Send for Handle {}
    unsafe impl Sync for Handle {}

    const PROCESS_VM_READ: u32 = 0x0010;
    const PROCESS_VM_WRITE: u32 = 0x0020;
    const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    const PROCESS_QUERY_LIMITED: u32 = 0x1000;
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_GUARD: u32 = 0x100;
    const STILL_ACTIVE: u32 = 259;

    fn last_err() -> io::Error {
        io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
    }

    pub fn list_processes() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(0x2, 0); // TH32CS_SNAPPROCESS
            if snap.is_null() || snap == (-1isize) as *mut c_void {
                return out;
            }
            let mut entry: ProcEntry32W = zeroed();
            entry.size = std::mem::size_of::<ProcEntry32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let name = String::from_utf16_lossy(
                        &entry.exe_file[..entry
                            .exe_file
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(entry.exe_file.len())],
                    );
                    out.push((entry.pid, name));
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
    }

    fn enumerate_regions(handle: *mut c_void) -> Vec<ProcessRegion> {
        let mut regions = Vec::new();
        let mut addr: usize = 0;
        let max = USER_VA_LEN as usize;
        while addr < max {
            let mut mbi: Mbi64 = unsafe { zeroed() };
            let r = unsafe {
                VirtualQueryEx(
                    handle,
                    addr as *const c_void,
                    &mut mbi,
                    std::mem::size_of::<Mbi64>(),
                )
            };
            if r == 0 {
                break;
            }
            let base = mbi.base_address as u64;
            let end = base + mbi.region_size as u64;
            if end <= addr as u64 {
                break;
            }
            let prot = mbi.protect & 0xFF;
            let readable = mbi.state == MEM_COMMIT
                && mbi.protect & PAGE_GUARD == 0
                && prot != PAGE_NOACCESS
                && prot != 0;
            let writable = readable
                && matches!(prot, 0x04 | 0x08 | 0x40 | 0x80);
            regions.push(ProcessRegion {
                base,
                end,
                readable,
                writable,
                committed: mbi.state == MEM_COMMIT,
            });
            addr = end as usize;
        }
        coalesce(regions)
    }

    pub fn open(pid: u32, name: String) -> io::Result<ProcessSource> {
        let access = PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION;
        let mut handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            let access2 = PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_LIMITED;
            handle = unsafe { OpenProcess(access2, 0, pid) };
        }
        if handle.is_null() {
            return Err(last_err());
        }
        let regions = enumerate_regions(handle);
        Ok(ProcessSource {
            pid,
            name,
            regions,
            cache: Mutex::new(HashMap::new()),
            handle: Handle(handle),
        })
    }

    pub fn read_memory(src: &ProcessSource, addr: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut readn: usize = 0;
        let ok = unsafe {
            ReadProcessMemory(
                src.handle.0,
                addr as *const c_void,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                &mut readn,
            )
        };
        if ok != 0 && readn == buf.len() {
            Ok(())
        } else if readn > 0 {
            Ok(()) // partial: rest stays zero-filled by caller buffer
        } else {
            Err(last_err())
        }
    }

    pub fn write_memory(src: &ProcessSource, addr: u64, buf: &[u8]) -> io::Result<()> {
        let mut written: usize = 0;
        let ok = unsafe {
            WriteProcessMemory(
                src.handle.0,
                addr as *const c_void,
                buf.as_ptr() as *const c_void,
                buf.len(),
                &mut written,
            )
        };
        if ok != 0 && written == buf.len() {
            Ok(())
        } else {
            Err(last_err())
        }
    }

    pub fn refresh(_src: &ProcessSource) {}

    pub fn is_alive(src: &ProcessSource) -> bool {
        let mut code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(src.handle.0, &mut code) };
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::{Seek, SeekFrom};
    use std::os::unix::fs::FileExt;

    const PTRACE_ATTACH: u32 = 16;
    const PTRACE_DETACH: u32 = 17;

    extern "C" {
        fn ptrace(request: u32, pid: i32, addr: *mut std::ffi::c_void, data: *mut std::ffi::c_void) -> i64;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        fn kill(pid: i32, sig: i32) -> i32;
    }

    pub fn list_processes() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/proc") {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(pid) = name.parse::<u32>() else { continue };
                let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                out.push((pid, if comm.is_empty() { "?".into() } else { comm }));
            }
        }
        out.sort_by_key(|&(p, _)| p);
        out
    }

    fn read_regions(pid: u32) -> io::Result<Vec<ProcessRegion>> {
        let maps = std::fs::read_to_string(format!("/proc/{pid}/maps"))?;
        let mut regions = Vec::new();
        for line in maps.lines() {
            let mut parts = line.split_whitespace();
            let Some(range) = parts.next() else { continue };
            let Some(perms) = parts.next() else { continue };
            let Some((lo, hi)) = range.split_once('-') else { continue };
            let (Ok(base), Ok(end)) = (
                u64::from_str_radix(lo, 16),
                u64::from_str_radix(hi, 16),
            ) else {
                continue;
            };
            let p = perms.as_bytes();
            regions.push(ProcessRegion {
                base,
                end,
                readable: p.first() == Some(&b'r'),
                writable: p.get(1) == Some(&b'w'),
                committed: true,
            });
        }
        Ok(coalesce(regions))
    }

    pub fn open(pid: u32, name: String) -> io::Result<ProcessSource> {
        let regions = read_regions(pid)?;
        let ipid = pid as i32;
        let mut attached = false;
        // Self-attach deadlocks waitpid and breaks the mem open; own
        // memory opens directly.
        if pid != std::process::id() {
            unsafe {
                if ptrace(PTRACE_ATTACH, ipid, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                    attached = true;
                    let mut status: i32 = 0;
                    waitpid(ipid, &mut status, 0);
                }
            }
        }
        let mem = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!("/proc/{pid}/mem"));
        let mem = match mem {
            Ok(f) => Some(f),
            Err(e) => {
                if attached {
                    unsafe {
                        ptrace(PTRACE_DETACH, ipid, std::ptr::null_mut(), std::ptr::null_mut());
                    }
                }
                return Err(e);
            }
        };
        Ok(ProcessSource {
            pid,
            name,
            regions,
            cache: Mutex::new(HashMap::new()),
            mem: Mutex::new(mem),
            attached: std::sync::atomic::AtomicBool::new(attached),
        })
    }

    pub fn read_memory(src: &ProcessSource, addr: u64, buf: &mut [u8]) -> io::Result<()> {
        let guard = src.mem.lock().unwrap();
        let Some(f) = guard.as_ref() else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "process memory not open"));
        };
        let mut done = 0usize;
        while done < buf.len() {
            match f.read_at(&mut buf[done..], addr + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if done > 0 {
                        break;
                    }
                    return Err(e);
                }
            }
        }
        if done == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short read"));
        }
        Ok(())
    }

    pub fn write_memory(src: &ProcessSource, addr: u64, buf: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let guard = src.mem.lock().unwrap();
        let Some(f) = guard.as_ref() else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "process memory not open"));
        };
        let mut tmp = f.try_clone()?;
        tmp.seek(SeekFrom::Start(addr))?;
        tmp.write_all(buf)
    }

    pub fn refresh(_src: &ProcessSource) {}

    pub fn is_alive(src: &ProcessSource) -> bool {
        unsafe { kill(src.pid as i32, 0) == 0 }
    }

    impl Drop for ProcessSource {
        fn drop(&mut self) {
            if self.attached.load(std::sync::atomic::Ordering::Relaxed) {
                unsafe {
                    ptrace(
                        PTRACE_DETACH,
                        self.pid as i32,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                }
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;

    pub fn list_processes() -> Vec<(u32, String)> {
        Vec::new()
    }

    pub fn open(_pid: u32, _name: String) -> io::Result<ProcessSource> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "process memory is not supported on this platform",
        ))
    }

    pub fn read_memory(_src: &ProcessSource, _addr: u64, _buf: &mut [u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
    }

    pub fn write_memory(_src: &ProcessSource, _addr: u64, _buf: &[u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
    }

    pub fn refresh(_src: &ProcessSource) {}

    pub fn is_alive(_src: &ProcessSource) -> bool {
        false
    }
}

impl crate::document::ByteSource for ProcessSource {
    fn len(&self) -> u64 {
        USER_VA_LEN
    }

    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        ProcessSource::read_at(self, pos, buf)
    }

    fn write_at(&self, pos: u64, buf: &[u8]) -> io::Result<usize> {
        ProcessSource::write_at(self, pos, buf)
    }

    fn refresh(&self) {
        ProcessSource::refresh(self)
    }

    fn is_alive(&self) -> bool {
        ProcessSource::is_alive(self)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn list_processes_sorted_pid_descending() {
        let v = super::list_processes();
        assert!(
            v.windows(2).all(|w| w[0].0 >= w[1].0),
            "pids must be in descending order: {v:?}"
        );
    }
}
