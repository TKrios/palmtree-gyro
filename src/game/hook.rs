//! Non-conflicting call-site hook on `LOOK_PULL` (`0x0322_0CD3` & `0x0420_A142`).
//! Chains cleanly to each site's existing target (preserving Tequila mouselook, truekeys,
//! and right-stick look) and patches each 5-byte `call rel32` with one aligned `AtomicU64` store.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc, VirtualProtect, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use super::{
    ENGINE_TIME_MS, LOOK_PULL_CALLS, effective_zoom_factor, evaluate_aim_eligibility,
    extract_call_target, peek, share_latched, splice_call_in_qword, state,
};
use crate::config::{ControllerToggle, LIVE_CONFIG};
use crate::dualsense::win_hid;
use crate::gyro::ATOMIC_DELTA;
use crate::log;

const STUB_LEN: usize = 14;
const MAX_REL_REACH: usize = 0x5FFF_0000; // ±1.5 GB safe margin inside rel32 (±2 GB).
const STALE_GAP_US: u64 = 250_000;

static GAME_BASE: AtomicUsize = AtomicUsize::new(0);
static ORIG_TARGETS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static SAVED_QWORDS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static PATCHED_QWORDS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static INSTALLED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// Toggle hotkey / controller-button state (defaults to enabled).
static HOTKEY_ENABLED: AtomicBool = AtomicBool::new(true);
static HOTKEY_PREV_DOWN: AtomicBool = AtomicBool::new(false);

/// Diagnostics state transition tracking.
static LAST_AIMING: AtomicBool = AtomicBool::new(false);
static LAST_LOGGED_FOV_BITS: AtomicU32 = AtomicU32::new(0);

/// Multi-camera same-tick delta latch: `(block, when_us, engine_ms, dh_bits, dp_bits)`.
static LATCH: std::sync::Mutex<(usize, u64, u32, u32, u32)> = std::sync::Mutex::new((0, 0, 0, 0, 0));
static LAST_LOOK_US: AtomicU64 = AtomicU64::new(0);

fn now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}

fn update_hotkey(
    toggle_vk: u32,
    window_focused: bool,
    pad_toggled: bool,
    controller_toggle: ControllerToggle,
) -> bool {
    if !window_focused || toggle_vk == 0 || toggle_vk > 0xFF {
        HOTKEY_PREV_DOWN.store(false, Ordering::Relaxed);
    } else {
        let down = unsafe { (GetAsyncKeyState(toggle_vk as i32) as u16) & 0x8000 != 0 };
        let was_down = HOTKEY_PREV_DOWN.swap(down, Ordering::Relaxed);
        if down && !was_down {
            let now = !HOTKEY_ENABLED.load(Ordering::Relaxed);
            HOTKEY_ENABLED.store(now, Ordering::Relaxed);
            log::info(&format!(
                "hotkey: gyro {} (vk=0x{toggle_vk:02X})",
                if now { "ENABLED" } else { "PAUSED" }
            ));
        }
    }
    if pad_toggled && window_focused && controller_toggle == ControllerToggle::Mute {
        let now = !HOTKEY_ENABLED.load(Ordering::Relaxed);
        HOTKEY_ENABLED.store(now, Ordering::Relaxed);
        log::info(&format!(
            "toggle: gyro {} (DualSense Mute button)",
            if now { "ENABLED" } else { "PAUSED" }
        ));
    }
    HOTKEY_ENABLED.load(Ordering::Relaxed)
}

unsafe extern "system" fn look_pull_site0(block: usize, flag: usize) -> u64 {
    look_pull_common(0, block, flag)
}

unsafe extern "system" fn look_pull_site1(block: usize, flag: usize) -> u64 {
    look_pull_common(1, block, flag)
}

fn look_pull_common(site_idx: usize, block: usize, flag: usize) -> u64 {
    let target = ORIG_TARGETS[site_idx].load(Ordering::Acquire);
    let orig: unsafe extern "system" fn(usize, usize) -> u64 =
        unsafe { std::mem::transmute(target) };
    // Always invoke the previous target first so the game's stick turn, Tequila mouselook,
    // and truekeys run completely normally.
    let result = unsafe { orig(block, flag) };

    let base = GAME_BASE.load(Ordering::Acquire);
    if base == 0 || !peek::ptr_ok(block) {
        return result;
    }

    let cfg = LIVE_CONFIG.load();
    let pad_toggled = win_hid::take_pad_toggle_pressed();
    let snap = state::snapshot(base, block, win_hid::hid_l2_analog());
    let hotkey_on = update_hotkey(
        cfg.toggle_vk,
        snap.window_focused,
        pad_toggled,
        cfg.controller_toggle,
    );
    let aiming = evaluate_aim_eligibility(&snap, &cfg, hotkey_on);

    let z30x = peek::rf32(block + 0x30);
    let z30y = peek::rf32(block + 0x34);
    let zx = effective_zoom_factor(&cfg, z30x, snap.gameplay_fov_deg);
    let zy = effective_zoom_factor(&cfg, z30y, snap.gameplay_fov_deg);

    win_hid::set_aiming_active(aiming);
    let prev_aiming = LAST_AIMING.swap(aiming, Ordering::Relaxed);
    if prev_aiming != aiming {
        let next_bits = if aiming {
            snap.gameplay_fov_deg.map_or(0, f32::to_bits)
        } else {
            0
        };
        LAST_LOGGED_FOV_BITS.store(next_bits, Ordering::Relaxed);
        log::debug(&format!(
            "aim state -> {} (weapon={:?} hash=0x{:08X} fire_type={}, minigame={}, aim_val={:?}, fov={:?}, z20=({:.2},{:.2}), z30=({:.2},{:.2}), zoom=({:.2},{:.2}), in_veh={}, locked={}, wheel={})",
            if aiming { "ACTIVE" } else { "IDLE" },
            snap.weapon,
            snap.weapon_hash,
            snap.weapon_fire_type,
            snap.minigame_active,
            snap.aim_value,
            snap.gameplay_fov_deg,
            peek::rf32(block + 0x20),
            peek::rf32(block + 0x24),
            z30x,
            z30y,
            zx,
            zy,
            snap.in_vehicle,
            snap.block_locked,
            snap.radial_wheel,
        ));
    } else if aiming {
        if let Some(fov) = snap.gameplay_fov_deg {
            let prev_bits = LAST_LOGGED_FOV_BITS.load(Ordering::Relaxed);
            let prev_fov = (prev_bits != 0).then(|| f32::from_bits(prev_bits));
            if prev_fov.is_none_or(|p| (fov - p).abs() >= 2.0) {
                LAST_LOGGED_FOV_BITS.store(fov.to_bits(), Ordering::Relaxed);
                log::debug(&format!(
                    "scope zoom: fov={fov:.1} deg -> eff_zoom=({zx:.2},{zy:.2}) (z20=({:.2},{:.2}), z30=({z30x:.2},{z30y:.2}))",
                    peek::rf32(block + 0x20),
                    peek::rf32(block + 0x24),
                ));
            }
        }
    }

    let now = now_us();
    let last_us = LAST_LOOK_US.swap(now, Ordering::Relaxed);
    if !aiming {
        ATOMIC_DELTA.clear();
        if let Ok(mut latch) = LATCH.try_lock() {
            *latch = (0, 0, 0, 0, 0);
        }
        return result;
    }

    let engine_ms = peek::r32(base + ENGINE_TIME_MS);
    let (dh_raw, dp_raw) = {
        let Ok(mut latch) = LATCH.try_lock() else {
            return result;
        };
        let (last_block, latch_us, latch_ms, ldh, ldp) = *latch;
        if share_latched(last_block, block, now.saturating_sub(latch_us), latch_ms, engine_ms) {
            (f32::from_bits(ldh), f32::from_bits(ldp))
        } else if last_us != 0 && now.saturating_sub(last_us) > STALE_GAP_US {
            ATOMIC_DELTA.clear();
            *latch = (0, 0, 0, 0, 0);
            return result;
        } else {
            let (dh, dp) = ATOMIC_DELTA.take_rad();
            *latch = (block, now, engine_ms, dh.to_bits(), dp.to_bits());
            (dh, dp)
        }
    };

    if dh_raw == 0.0 && dp_raw == 0.0 {
        return result;
    }

    let dh = dh_raw * zx;
    let dp = dp_raw * zy;
    if !dh.is_finite() || !dp.is_finite() {
        return result;
    }

    unsafe {
        let h_ptr = block as *mut f32;
        let p_ptr = (block + 0x04) as *mut f32;
        let h = h_ptr.read_unaligned();
        let p = p_ptr.read_unaligned();
        h_ptr.write_unaligned(if h.is_finite() { h + dh } else { dh });
        p_ptr.write_unaligned(if p.is_finite() { p + dp } else { dp });
        // Mark the LookInputBlock as fresh, matching RAGE pad/mouselook convention.
        ((block + 0x8C) as *mut f32).write_unaligned(1.0);
        ((block + 0x90) as *mut u32).write_unaligned(engine_ms);
        ((block + 0x94) as *mut u8).write(1);
    }

    result
}

/// Allocates a single executable page within ±1.5 GB of `base`, writes two 14-byte jump stubs,
/// and seals the page to `PAGE_EXECUTE_READ` (no RWX page left mapped).
fn alloc_near_stubs(base: usize, image_size: usize, targets: [usize; 2]) -> Option<[usize; 2]> {
    let align_up_64k = |v: usize| (v + 0xFFFF) & !0xFFFF;
    let start_up = align_up_64k(base.saturating_add(image_size));
    let end_up = base.saturating_add(MAX_REL_REACH);
    let start_down = base.saturating_sub(0x10000) & !0xFFFF;
    let end_down = base.saturating_sub(MAX_REL_REACH).max(0x1000_0000);

    let try_range = |mut addr: usize, limit: usize, step_up: bool| -> Option<usize> {
        while if step_up { addr < limit } else { addr > limit } {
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
            if mbi.State == MEM_FREE && mbi.RegionSize >= 0x1000 {
                let candidate = align_up_64k(mbi.BaseAddress as usize);
                if candidate >= mbi.BaseAddress as usize
                    && candidate.saturating_add(0x1000) <= (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize)
                    && i32::try_from(candidate as i64 - (base as i64 + image_size as i64)).is_ok()
                {
                    let p = unsafe {
                        VirtualAlloc(candidate as *const c_void, 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                    };
                    if !p.is_null() {
                        return Some(p as usize);
                    }
                }
            }
            addr = if step_up {
                (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize.max(0x10000))
            } else if (mbi.BaseAddress as usize) <= 0x10000 {
                break;
            } else {
                (mbi.BaseAddress as usize).saturating_sub(0x10000)
            };
        }
        None
    };

    let page = try_range(start_up, end_up, true).or_else(|| try_range(start_down, end_down, false))?;

    let mut stub_addrs = [0usize; 2];
    unsafe {
        for (i, &tgt) in targets.iter().enumerate() {
            let stub = page + i * 32;
            let mut code = [0xCCu8; STUB_LEN];
            code[0..6].copy_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
            code[6..14].copy_from_slice(&(tgt as u64).to_le_bytes());
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB_LEN);
            stub_addrs[i] = stub;
        }
        let mut old = 0u32;
        if VirtualProtect(page as *const c_void, 0x1000, PAGE_EXECUTE_READ, &mut old) == 0 {
            log::warn("hook: VirtualProtect(PAGE_EXECUTE_READ) failed on stub page");
            return None;
        }
        FlushInstructionCache(GetCurrentProcess(), page as *const c_void, 64);
    }
    Some(stub_addrs)
}

/// Fallback stub placement inside PE `.pdata` inter-function `0xCC` padding.
fn alloc_pdata_stubs(base: usize, targets: [usize; 2]) -> Option<[usize; 2]> {
    let e_lfanew = peek::r32(base + 0x3C) as usize;
    let dir = base + e_lfanew + 0x18 + 112 + 8 * 3;
    let pdata_rva = peek::r32(dir) as usize;
    let pdata_size = peek::r32(dir + 4) as usize;
    if pdata_rva == 0 || pdata_size < 24 {
        return None;
    }
    let count = pdata_size / 12;
    let mut found = [0usize; 2];
    let mut slot = 0usize;
    let mut i = 0usize;
    while i + 1 < count && slot < 2 {
        let end = peek::r32(base + pdata_rva + i * 12 + 4) as usize;
        let next = peek::r32(base + pdata_rva + (i + 1) * 12) as usize;
        i += 1;
        if next < end + STUB_LEN {
            continue;
        }
        let gap_len = (next - end).min(STUB_LEN);
        let mut pad = [0u8; STUB_LEN];
        if !peek::read_bytes(base + end, &mut pad[..gap_len]) || !pad.iter().all(|&b| b == 0xCC) {
            continue;
        }
        let stub = base + end;
        let mut code = [0xCCu8; STUB_LEN];
        code[0..6].copy_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
        code[6..14].copy_from_slice(&(targets[slot] as u64).to_le_bytes());
        unsafe {
            let mut old = 0u32;
            if VirtualProtect(stub as *const c_void, STUB_LEN, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return None;
            }
            std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB_LEN);
            let mut unused = 0u32;
            VirtualProtect(stub as *const c_void, STUB_LEN, old, &mut unused);
            FlushInstructionCache(GetCurrentProcess(), stub as *const c_void, STUB_LEN);
        }
        found[slot] = stub;
        slot += 1;
    }
    (slot == 2).then_some(found)
}

/// Installs call-site hooks on both `LOOK_PULL` callers, chaining to their existing targets.
pub fn install_hooks(base: usize, image_size: usize) -> Result<(), String> {
    let handlers = [
        look_pull_site0 as *const () as usize,
        look_pull_site1 as *const () as usize,
    ];

    let mut orig_qwords = [0u64; 2];
    let mut prev_targets = [0usize; 2];
    for (i, &site_rva) in LOOK_PULL_CALLS.iter().enumerate() {
        let offset_in_q = site_rva & 7;
        if offset_in_q + 5 > 8 {
            return Err(format!("call site RVA {site_rva:#x} crosses 8-byte alignment boundary"));
        }
        let site_addr = base + site_rva;
        let aligned_addr = base + (site_rva & !7);
        let mut qbytes = [0u8; 8];
        if !peek::read_bytes(aligned_addr, &mut qbytes) {
            return Err(format!("cannot read call site at {site_addr:#x}"));
        }
        let qword = u64::from_le_bytes(qbytes);
        let mut bytes5 = [0u8; 5];
        bytes5.copy_from_slice(&qbytes[offset_in_q..offset_in_q + 5]);
        let Some(prev) = extract_call_target(site_addr, bytes5) else {
            return Err(format!("site RVA {site_rva:#x} is not a call rel32 (opcode {:#x})", bytes5[0]));
        };
        orig_qwords[i] = qword;
        prev_targets[i] = prev;
    }

    let stubs = alloc_near_stubs(base, image_size, handlers)
        .or_else(|| {
            log::warn("hook: near-VA VirtualAlloc failed; falling back to .pdata padding");
            alloc_pdata_stubs(base, handlers)
        })
        .ok_or_else(|| "could not allocate executable jump stubs within ±2 GB of game image".to_string())?;

    GAME_BASE.store(base, Ordering::Release);
    for i in 0..2 {
        ORIG_TARGETS[i].store(prev_targets[i], Ordering::Release);
        SAVED_QWORDS[i].store(orig_qwords[i], Ordering::Release);
    }

    for (i, &site_rva) in LOOK_PULL_CALLS.iter().enumerate() {
        let site_addr = base + site_rva;
        let aligned_addr = base + (site_rva & !7);
        let offset_in_q = site_rva & 7;
        let Ok(rel32) = i32::try_from(stubs[i] as i64 - (site_addr as i64 + 5)) else {
            return Err(format!("stub {:#x} out of rel32 reach of {site_addr:#x}", stubs[i]));
        };
        let patched_q = splice_call_in_qword(orig_qwords[i], offset_in_q, rel32);
        unsafe {
            let mut old = 0u32;
            if VirtualProtect(aligned_addr as *const c_void, 8, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return Err(format!("VirtualProtect failed at {aligned_addr:#x}"));
            }
            let slot = &*(aligned_addr as *const AtomicU64);
            slot.store(patched_q, Ordering::Release);
            let mut unused = 0u32;
            VirtualProtect(aligned_addr as *const c_void, 8, old, &mut unused);
            FlushInstructionCache(GetCurrentProcess(), site_addr as *const c_void, 5);
        }
        PATCHED_QWORDS[i].store(patched_q, Ordering::Release);
        INSTALLED[i].store(true, Ordering::Release);
        log::info(&format!(
            "hook: site RVA {site_rva:#x} -> stub {:#x} (chained prev target {:#x}, game+{:#x})",
            stubs[i],
            prev_targets[i],
            prev_targets[i].wrapping_sub(base),
        ));
    }

    if state::init_fov_reader(base) {
        log::info("hook: live gameplay FOV reader enabled (optical scope zoom scaling active)");
    } else {
        log::info("hook: live gameplay FOV signature mismatch; falling back to LookInputBlock zoom");
    }

    Ok(())
}

/// Restores original `call rel32` bytes if they are still owned by this DLL.
pub fn uninstall_hooks() {
    let base = GAME_BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    for (i, &site_rva) in LOOK_PULL_CALLS.iter().enumerate() {
        if !INSTALLED[i].swap(false, Ordering::AcqRel) {
            continue;
        }
        let aligned_addr = base + (site_rva & !7);
        let expected = PATCHED_QWORDS[i].load(Ordering::Acquire);
        let saved = SAVED_QWORDS[i].load(Ordering::Acquire);
        unsafe {
            let slot = &*(aligned_addr as *const AtomicU64);
            if slot.load(Ordering::Acquire) != expected {
                log::warn(&format!("hook: site RVA {site_rva:#x} modified externally; leaving intact"));
                continue;
            }
            let mut old = 0u32;
            if VirtualProtect(aligned_addr as *const c_void, 8, PAGE_EXECUTE_READWRITE, &mut old) != 0 {
                slot.store(saved, Ordering::Release);
                let mut unused = 0u32;
                VirtualProtect(aligned_addr as *const c_void, 8, old, &mut unused);
                FlushInstructionCache(GetCurrentProcess(), (base + site_rva) as *const c_void, 5);
                log::info(&format!("hook: restored site RVA {site_rva:#x}"));
            }
        }
    }
    win_hid::set_aiming_active(false);
    ATOMIC_DELTA.clear();
}
