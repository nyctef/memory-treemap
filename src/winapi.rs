//! Safe wrappers over the handful of Win32 calls needed to inspect another process's memory.
//!
//! This is the only module in the crate allowed to contain `unsafe` (see `#![deny(unsafe_code)]`
//! in `main.rs`). Every `unsafe` block has a `SAFETY:` comment saying why that particular call
//! cannot cause undefined behaviour, relying only on the invariants stated here and on the
//! documented behaviour of the Win32 function.
//!
//! The key invariant is on [`ProcessHandle`]: the wrapped `HANDLE` is always a live process
//! handle opened with `PROCESS_QUERY_INFORMATION | PROCESS_VM_READ`. The type has a private
//! field and no constructor other than [`ProcessHandle::open`], so safe code cannot violate it.
//!
//! Addresses of the *target* process are passed around as plain `u64`s. They are never
//! dereferenced in this process; Win32 only uses them as lookup keys in the target's address
//! space, so a stale or bogus address can produce an error return but not UB here.

#![allow(unsafe_code)]
#![warn(clippy::undocumented_unsafe_blocks)]

use std::ffi::c_void;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQueryEx};
use windows::Win32::System::ProcessStatus::{GetMappedFileNameW, K32QueryWorkingSet};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};

// The working set buffer is a `Vec<u64>` that the kernel fills with a
// `PSAPI_WORKING_SET_INFORMATION` (a `usize` count followed by `usize`-sized entries). That is
// only layout-compatible when `usize` is 8 bytes (size and alignment equal to `u64`).
const _: () = assert!(size_of::<usize>() == size_of::<u64>() && align_of::<usize>() <= align_of::<u64>());

const MEM_COMMIT: u32 = 0x1000;
const MEM_IMAGE: u32 = 0x100_0000;
const MEM_MAPPED: u32 = 0x4_0000;
const ERROR_BAD_LENGTH: i32 = 24;

/// Owned handle to another process, closed on drop.
///
/// Invariant: `self.0` is a valid, open process handle with `PROCESS_QUERY_INFORMATION` and
/// `PROCESS_VM_READ` access, owned exclusively by this value (never copied out, never closed
/// elsewhere).
pub struct ProcessHandle(HANDLE);

/// One run of pages with identical attributes in the target's address space.
pub struct MemRegion {
    pub base: u64,
    pub size: u64,
    pub alloc_base: u64,
    /// Committed memory backed by an image or mapped file (as opposed to private memory).
    pub file_backed: bool,
}

impl ProcessHandle {
    /// Opens `pid` for querying; `None` if access is denied or the process is gone.
    pub fn open(pid: u32) -> Option<Self> {
        // SAFETY: `OpenProcess` takes only plain values (access mask, bool, pid) and has no
        // memory-safety preconditions. On success it returns a fresh handle that nothing else
        // owns, which we immediately move into `ProcessHandle`, establishing its invariant:
        // the handle is open, has the requested access, and will be closed exactly once by
        // `Drop`. On failure we get `Err` and construct nothing.
        let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) }.ok()?;
        Some(Self(h))
    }

    /// Describes the region containing `addr` in the target process (or the next one above it).
    /// `None` when `addr` is beyond the last region or the query fails.
    pub fn query_region(&self, addr: u64) -> Option<MemRegion> {
        let mut m = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `self.0` is a live handle with `PROCESS_QUERY_INFORMATION` (type invariant),
        // which is the access `VirtualQueryEx` requires. The address is only a lookup key in
        // the target process and is not dereferenced here, so any value is acceptable (and
        // `without_provenance` makes that explicit). `&mut m` is a unique, aligned, writable
        // `MEMORY_BASIC_INFORMATION`, and the length passed is exactly its size, so the
        // function cannot write outside it.
        let got = unsafe {
            VirtualQueryEx(
                self.0,
                Some(std::ptr::without_provenance::<c_void>(addr as usize)),
                &mut m,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got == 0 {
            return None;
        }
        Some(MemRegion {
            base: m.BaseAddress as usize as u64,
            size: m.RegionSize as u64,
            alloc_base: m.AllocationBase as usize as u64,
            file_backed: m.State.0 == MEM_COMMIT && (m.Type.0 == MEM_IMAGE || m.Type.0 == MEM_MAPPED),
        })
    }

    /// NT path of the file mapped at `addr`, using `buf` as scratch space.
    pub fn mapped_file_name(&self, addr: u64, buf: &mut [u16]) -> Option<String> {
        // SAFETY: `self.0` is a live handle with `PROCESS_QUERY_INFORMATION | PROCESS_VM_READ`
        // (type invariant), the access `GetMappedFileNameW` requires. `addr` is a lookup key
        // in the target process and is not dereferenced here. `buf` is a valid, exclusively
        // borrowed slice; the `windows` binding passes its pointer together with its length in
        // characters, and the API writes at most that many `u16`s.
        let n = unsafe { GetMappedFileNameW(self.0, std::ptr::without_provenance::<c_void>(addr as usize), buf) } as usize;
        if n == 0 {
            return None;
        }
        // The API returns the number of characters copied, excluding the terminator. Clamp
        // anyway so a misbehaving return value can only truncate, never panic.
        Some(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
    }

    /// Reads the working-set entries of the process into `buf`, growing it if the kernel says
    /// it was too small (a handful of retries, since the set can grow between calls).
    ///
    /// On success returns the raw `PSAPI_WORKING_SET_BLOCK` entries (not including the leading
    /// count word). The caller keeps `buf` so it can be reused for the next process.
    pub fn query_working_set<'a>(&self, buf: &'a mut Vec<u64>) -> Option<&'a [u64]> {
        if buf.is_empty() {
            buf.push(0);
        }
        for _ in 0..6 {
            let cb = u32::try_from(buf.len().checked_mul(size_of::<u64>())?).ok()?;
            // SAFETY: `self.0` is a live handle with `PROCESS_QUERY_INFORMATION |
            // PROCESS_VM_READ` (type invariant), the access `K32QueryWorkingSet` requires.
            // `buf` is exclusively borrowed and non-empty, so its pointer is valid for writes
            // of `buf.len() * 8` bytes, which is exactly the `cb` passed, and the API never
            // writes more than `cb` bytes. The pointer is 8-aligned (`u64`), satisfying the
            // alignment of `PSAPI_WORKING_SET_INFORMATION` (checked by the const assertion
            // above). Every bit pattern is a valid `u64`, so a partial or failed write cannot
            // leave `buf` holding an invalid value, and `buf` was zero-initialised, so there
            // are no uninitialised bytes to read afterwards.
            let ok = unsafe { K32QueryWorkingSet(self.0, buf.as_mut_ptr().cast::<c_void>(), cb) }.as_bool();
            if ok {
                // `buf[0]` is the number of entries written; clamp so a bad count can't index
                // past the buffer.
                let n = (buf[0] as usize).min(buf.len() - 1);
                return Some(&buf[1..=n]);
            }
            // Read the error immediately, before any other call can overwrite it.
            if std::io::Error::last_os_error().raw_os_error() != Some(ERROR_BAD_LENGTH) {
                return None;
            }
            // On ERROR_BAD_LENGTH the first word holds the entry count the kernel wanted to
            // return. Leave headroom for growth between calls.
            let wanted = buf[0] as usize;
            *buf = vec![0; wanted.saturating_add(65536 + 1)];
        }
        None
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: by the type invariant `self.0` is an open handle owned solely by this value.
        // `drop` runs at most once and there is no other path that closes it (the field is
        // private, the type is not `Clone`, and the handle is never copied out), so this is
        // neither a double close nor a close of a handle that belongs to someone else.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
