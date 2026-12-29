//! Cross-launcher GTA VI (`game_scarlett_master.exe` 1.0.2.1) image discovery.
//! Works on Tequila (Classic `larp` & Native `tequila-pc`), Vodka / Vodka Continued,
//! Beer, LarpCity, VIctory, Darner, and Coroq.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, VirtualQuery,
};
use windows_sys::Win32::System::ProcessStatus::EnumProcessModules;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::{BUILD_TIMESTAMP, LOOK_NEXT, LOOK_NEXT_OFFSET, LOOK_PULL, MIN_IMAGE_SIZE, peek};

const MIN_SCAN_SIZE: usize = 64 << 20;
const USER_MAX_ADDR: usize = 0x7FFF_0000_0000;

static GIVEN_BASE: AtomicUsize = AtomicUsize::new(0);

/// Struct layout passed by Coroq launcher's `coroq_on_title_mapped` callback (version 1, 32 B).
#[repr(C)]
pub struct CoroqTitle {
    pub struct_size: u32,
    pub version: u32,
    pub image_base: *mut c_void,
    pub image_size: u64,
    pub exe_path: *const u16,
}

/// Registers a launcher-provided game image base (used by Coroq).
pub fn set_given_base(base: usize, size: u64) -> Result<(), &'static str> {
    if size < MIN_SCAN_SIZE as u64 {
        return Err("image smaller than 64 MB");
    }
    if validate_game_image(base).is_none() {
        return Err("image signature/timestamp does not match GTA VI 1.0.2.1");
    }
    GIVEN_BASE.store(base, Ordering::Release);
    Ok(())
}

/// Validates that `base` holds a mapped GTA VI 1.0.2.1 PE image by checking `MZ`, `PE\0\0`,
/// `TimeDateStamp`, `SizeOfImage`, and the unpatched `LOOK_PULL + 18` signature bytes.
pub fn validate_game_image(base: usize) -> Option<usize> {
    if base < 0x1_0000 {
        return None;
    }
    let mut dos = [0u8; 0x40];
    if !peek::read_bytes(base, &mut dos) {
        return None;
    }
    if dos[0] != b'M' || dos[1] != b'Z' {
        return None;
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as usize;
    if e_lfanew == 0 || e_lfanew > 0x1000 {
        return None;
    }
    let mut nt = [0u8; 0x58];
    if !peek::read_bytes(base + e_lfanew, &mut nt) {
        return None;
    }
    if &nt[0..4] != b"PE\0\0" {
        return None;
    }
    let timestamp = u32::from_le_bytes([nt[8], nt[9], nt[10], nt[11]]);
    if timestamp != BUILD_TIMESTAMP {
        return None;
    }
    // OptionalHeader64 starts at offset 0x18; SizeOfImage is at OptionalHeader + 0x38 (= nt + 0x50).
    let size_of_image = u32::from_le_bytes([nt[0x50], nt[0x51], nt[0x52], nt[0x53]]);
    if size_of_image < MIN_IMAGE_SIZE {
        return None;
    }
    let mut sig = [0u8; 6];
    if !peek::read_bytes(base + LOOK_PULL + LOOK_NEXT_OFFSET, &mut sig) {
        return None;
    }
    if sig != LOOK_NEXT {
        return None;
    }
    Some(size_of_image as usize)
}

/// Finds the mapped GTA VI 1.0.2.1 image base and size, along with a human-readable match rule.
pub fn find_game_image() -> Option<(usize, usize, &'static str)> {
    let given = GIVEN_BASE.load(Ordering::Acquire);
    if given != 0 {
        if let Some(size) = validate_game_image(given) {
            return Some((given, size, "launcher callback"));
        }
    }

    // Standard loader module enumeration (Tequila Classic, Tequila Native, Vodka, Beer, etc.).
    let mut mods = [std::ptr::null_mut::<c_void>() as HMODULE; 1024];
    let mut needed = 0u32;
    let ok = unsafe {
        EnumProcessModules(
            GetCurrentProcess(),
            mods.as_mut_ptr(),
            std::mem::size_of_val(&mods) as u32,
            &mut needed,
        )
    };
    if ok != 0 {
        let count = ((needed as usize) / std::mem::size_of::<HMODULE>()).min(mods.len());
        for &m in &mods[..count] {
            let base = m as usize;
            if let Some(size) = validate_game_image(base) {
                return Some((base, size, "EnumProcessModules"));
            }
        }
    }

    // Fallback for launchers that manually map the title without registering it in PEB.Ldr.
    let mut addr = 0x10000usize;
    while addr < USER_MAX_ADDR {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let got = unsafe {
            VirtualQuery(
                addr as *const c_void,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got == 0 {
            break;
        }
        let region_base = mbi.BaseAddress as usize;
        let region_size = mbi.RegionSize;
        if mbi.State == MEM_COMMIT
            && (mbi.Type == MEM_IMAGE || mbi.Type == MEM_PRIVATE)
            && region_base == mbi.AllocationBase as usize
            && region_size >= 0x1000
        {
            if let Some(size) = validate_game_image(region_base) {
                return Some((region_base, size, "VirtualQuery scan"));
            }
        }
        let Some(next) = region_base.checked_add(region_size.max(0x1000)) else {
            break;
        };
        addr = next;
    }

    None
}
