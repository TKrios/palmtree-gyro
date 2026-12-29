//! Fault-tolerant memory reads via `ReadProcessMemory(GetCurrentProcess(), ...)` so walking
//! transient ECS, HUD, or PE structures never raises an unhandled access violation.

use std::ffi::c_void;

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Checks that an address looks like a plausible aligned user-space pointer.
#[inline]
pub fn ptr_ok(addr: usize) -> bool {
    addr >= 0x1_0000 && (addr as u64 >> 47) == 0 && (addr & 3) == 0
}

/// Copies `out.len()` bytes from `addr` in the current process into `out`.
pub fn read_bytes(addr: usize, out: &mut [u8]) -> bool {
    if out.is_empty() || addr < 0x1_0000 || (addr as u64 >> 47) != 0 {
        return false;
    }
    let mut read = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const c_void,
            out.as_mut_ptr().cast::<c_void>(),
            out.len(),
            &mut read,
        )
    };
    ok != 0 && read == out.len()
}

pub fn copy(addr: usize, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > (64 << 20) {
        return None;
    }
    let mut buf = vec![0u8; len];
    read_bytes(addr, &mut buf).then_some(buf)
}

#[inline]
fn read_array<const N: usize>(addr: usize) -> Option<[u8; N]> {
    let mut buf = [0u8; N];
    read_bytes(addr, &mut buf).then_some(buf)
}

pub fn r8(addr: usize) -> u8 {
    read_array::<1>(addr).map_or(0, |b| b[0])
}

pub fn r16(addr: usize) -> u16 {
    read_array::<2>(addr).map_or(0, u16::from_le_bytes)
}

pub fn r32(addr: usize) -> u32 {
    read_array::<4>(addr).map_or(0, u32::from_le_bytes)
}

pub fn r64(addr: usize) -> usize {
    read_array::<8>(addr).map_or(0, |b| u64::from_le_bytes(b) as usize)
}

pub fn rf32(addr: usize) -> f32 {
    f32::from_bits(r32(addr))
}
