//! Live game-state snapshot reader for strict on-foot weapon aiming detection.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{
    CAM_FOV_LOAD, CAM_FOV_LOAD_CODE, CAM_FOV_OFFSET, CAM_FRAME_GETTER, CAM_FRAME_GETTER_CODE,
    CAM_FRAME_GLOBAL, ECS_EQUIPPED_COMP, ECS_INVENTORY_COMP, ECS_POOLS, ECS_STRIDE, ECS_TABLE,
    EXTRA_PAUSE, FISHING_HOOK, FISHING_REEL_HORIZONTAL, FISHING_REEL_VERTICAL, FISHING_RESET_CAST,
    GAMEPLAY_PAD_OF_PED, GameSnapshot, HUD_PAUSE_MENU, HUD_QUICK_SELECT, HUD_SHOP_MENU,
    HUD_STD_STATE_VFN, LOCAL_PLAYER, MENU_PAUSE, ON_FOOT_AIM_ACTIONS, PAD_ONE, POOL_ADJUST_AIM_LR,
    POOL_SHOOT_UD, RESOLVE_ACTION, SYS_PAUSE, UI_FRONTEND_ACTIVE, UI_HUD_MGR, UI_MODAL_MGR,
    USER_PAUSE, VEHICLE_OF_PED, WEAPON_UNARMED, WeaponClass, classify_weapon, peek,
};

type Guid = (u64, u64);

#[derive(Clone, Copy, Debug)]
struct WeaponInfo {
    class: WeaponClass,
    hash: u32,
    fire_type: u32,
}

impl WeaponInfo {
    const UNKNOWN: Self = Self {
        class: WeaponClass::Unknown,
        hash: 0,
        fire_type: 0,
    };

    const UNARMED: Self = Self {
        class: WeaponClass::Unarmed,
        hash: WEAPON_UNARMED,
        fire_type: 0,
    };
}

struct CachedWeapon {
    guid: Option<Guid>,
    info: WeaponInfo,
}

static WEAPON_CACHE: Mutex<CachedWeapon> = Mutex::new(CachedWeapon {
    guid: None,
    info: WeaponInfo::UNKNOWN,
});

/// `0` = unchecked, `1` = signatures verified, `2` = mismatch (fall back to `LookInputBlock`).
static FOV_SIG_STATE: AtomicU8 = AtomicU8::new(0);

/// Returns `true` when the game window currently owns foreground focus.
pub fn is_window_focused() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        pid != 0 && pid == GetCurrentProcessId()
    }
}

/// Verifies the camera frame getter and FOV load instructions before reading live FOV.
pub fn init_fov_reader(base: usize) -> bool {
    let mut getter = [0u8; CAM_FRAME_GETTER_CODE.len()];
    let mut load = [0u8; CAM_FOV_LOAD_CODE.len()];
    let valid = peek::read_bytes(base + CAM_FRAME_GETTER, &mut getter)
        && getter == CAM_FRAME_GETTER_CODE
        && peek::read_bytes(base + CAM_FOV_LOAD, &mut load)
        && load == CAM_FOV_LOAD_CODE;
    FOV_SIG_STATE.store(if valid { 1 } else { 2 }, Ordering::Release);
    valid
}

fn read_gameplay_fov(base: usize) -> Option<f32> {
    let sig = match FOV_SIG_STATE.load(Ordering::Acquire) {
        0 => {
            if init_fov_reader(base) {
                1
            } else {
                2
            }
        }
        state => state,
    };
    if sig != 1 {
        return None;
    }
    let frame = peek::r64(base + CAM_FRAME_GLOBAL);
    if !peek::ptr_ok(frame) {
        return None;
    }
    let fov = peek::rf32(frame + CAM_FOV_OFFSET);
    (fov.is_finite() && (1.0..=170.0).contains(&fov)).then_some(fov)
}

fn hud_table(base: usize) -> Option<(usize, usize)> {
    let mgr = peek::r64(base + UI_HUD_MGR);
    if !peek::ptr_ok(mgr) {
        return None;
    }
    let entries = peek::r64(mgr + 0x20);
    let count = usize::from(peek::r16(mgr + 0x28));
    ((1..=4096).contains(&count) && peek::ptr_ok(entries)).then_some((entries, count))
}

fn hud_comp_visible(base: usize, entries: usize, count: usize, hash: u32) -> bool {
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let entry = entries + mid * 16;
        let entry_hash = peek::r32(entry);
        match entry_hash.cmp(&hash) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                let comp = peek::r64(entry + 8);
                if !peek::ptr_ok(comp) {
                    return false;
                }
                let vtbl = peek::r64(comp);
                if !peek::ptr_ok(vtbl) || peek::r64(vtbl + 0x28) != base + HUD_STD_STATE_VFN {
                    return false;
                }
                if peek::r8(comp + 0x3A) != 2 || peek::r16(comp + 0x38) != 0 {
                    return false;
                }
                let vis = peek::r32(comp + 0x34);
                return (vis & 2) != 0 || (vis & 1) == 0;
            }
        }
    }
    false
}

fn ecs_component(base: usize, player: usize, index: usize) -> Option<usize> {
    let id = peek::r32(player + 0x9C) as usize;
    if id & 0x3E_0000 != 0x6_0000 {
        return None;
    }
    let table = peek::r64(base + ECS_TABLE);
    let stride = peek::r32(base + ECS_STRIDE) as usize;
    if !peek::ptr_ok(table & !3) || stride == 0 {
        return None;
    }
    let slot = usize::from(peek::r16(table + ((id & 0x1_FFFF) * stride + index) * 2));
    if slot == 0xFFFF {
        return None;
    }
    let pools = peek::r64(base + ECS_POOLS);
    let start = peek::r64(pools + index * 16);
    let size = peek::r64(pools + index * 16 + 8);
    (peek::ptr_ok(start) && size != 0 && size < 0x10_0000).then_some(start + slot * size)
}

fn lookup_weapon_in_inventory(base: usize, player: usize, guid: Guid) -> WeaponInfo {
    let Some(inv) = ecs_component(base, player, ECS_INVENTORY_COMP) else {
        return WeaponInfo::UNKNOWN;
    };
    let tab = peek::r64(peek::r64(inv + 0x18) + 0x10);
    if !peek::ptr_ok(tab) {
        return WeaponInfo::UNKNOWN;
    }
    let groups = peek::r32(tab + 0x60) as usize;
    let table = peek::r64(tab + 0x68);
    if groups == 0 || groups > 1024 || !groups.is_power_of_two() || !peek::ptr_ok(table) {
        return WeaponInfo::UNKNOWN;
    }
    const GROUP_SIZE: usize = 0x190;
    let Some(raw) = peek::copy(table, groups * GROUP_SIZE) else {
        return WeaponInfo::UNKNOWN;
    };
    let rd64 = |o: usize| u64::from_le_bytes(raw[o..o + 8].try_into().unwrap_or([0; 8]));
    for g in 0..groups {
        let base_off = g * GROUP_SIZE;
        for i in 0..16 {
            if raw[base_off + i] & 0x80 != 0 {
                continue;
            }
            let e = base_off + 0x10 + i * 0x18;
            let lo = rd64(e);
            let hi = rd64(e + 8);
            if (lo, hi) != guid {
                continue;
            }
            let item = rd64(e + 16) as usize;
            if !peek::ptr_ok(item) {
                return WeaponInfo::UNKNOWN;
            }
            let eq = peek::r64(item + 0x78);
            let def = if peek::ptr_ok(eq) { peek::r64(eq + 0x28) } else { 0 };
            let info = if peek::ptr_ok(def) { peek::r64(def + 0x10) } else { 0 };
            if !peek::ptr_ok(info) {
                return WeaponInfo::UNKNOWN;
            }
            let hash = peek::r32(info + 0x20);
            let fire_type = peek::r32(info + 0x370);
            let class = classify_weapon(hash, fire_type);
            return WeaponInfo {
                class,
                hash,
                fire_type,
            };
        }
    }
    WeaponInfo::UNKNOWN
}

fn read_weapon_info(base: usize, player: usize) -> WeaponInfo {
    let Some(equipment) = ecs_component(base, player, ECS_EQUIPPED_COMP) else {
        return WeaponInfo::UNKNOWN;
    };
    let owner = peek::r64(equipment + 0x10);
    if !peek::ptr_ok(owner) {
        return WeaponInfo::UNKNOWN;
    }
    // Loadout slot 0 (right hand): current item pointer at record + 8.
    let current = peek::r64(owner + 0x58 + 0x30 + 8);
    if current == 0 {
        if let Ok(mut cache) = WEAPON_CACHE.try_lock() {
            cache.guid = None;
            cache.info = WeaponInfo::UNARMED;
        }
        return WeaponInfo::UNARMED;
    }
    if !peek::ptr_ok(current) {
        return WeaponInfo::UNKNOWN;
    }
    let lo = peek::r64(current) as u64;
    let hi = peek::r64(current + 8) as u64;
    if lo == 0 && hi == 0 {
        if let Ok(mut cache) = WEAPON_CACHE.try_lock() {
            cache.guid = None;
            cache.info = WeaponInfo::UNARMED;
        }
        return WeaponInfo::UNARMED;
    }
    let guid = (lo, hi);
    if let Ok(cache) = WEAPON_CACHE.try_lock() {
        if cache.guid == Some(guid) && cache.info.class != WeaponClass::Unknown {
            return cache.info;
        }
    }
    let info = lookup_weapon_in_inventory(base, player, guid);
    // Avoid caching Unknown so a transient weapon-switch inventory lag recovers on the next frame.
    if info.class != WeaponClass::Unknown {
        if let Ok(mut cache) = WEAPON_CACHE.try_lock() {
            cache.guid = Some(guid);
            cache.info = info;
        }
    }
    info
}

fn resolve_action_ptr(base: usize, action_id: usize) -> Option<usize> {
    let pad = base + PAD_ONE;
    let actions = peek::r64(pad + 0x308);
    if !peek::ptr_ok(actions) {
        return None;
    }
    let scheme = peek::r8(pad + 0x2A45);
    let binding = pad + 0x2A50 + 4 * action_id;
    let index = peek::r16(binding);
    let binding_scheme = peek::r8(binding + 2);
    if index == 0 || binding_scheme == 0 {
        return None;
    }
    let resolve: unsafe extern "system" fn(usize, u8, u16, u8) -> usize =
        unsafe { std::mem::transmute(base + RESOLVE_ACTION) };
    let action = unsafe { resolve(actions, scheme, index, binding_scheme) };
    peek::ptr_ok(action).then_some(action)
}

fn is_action_active(base: usize, action_id: usize) -> bool {
    let Some(action) = resolve_action_ptr(base, action_id) else {
        return false;
    };
    let count = peek::r32(action + 0x04) as usize;
    let array = peek::r64(action + 0x08);
    if count == 0 || count > 8 || !peek::ptr_ok(array) {
        return false;
    }
    (0..count).any(|i| {
        let mapping = peek::r64(array + 8 * i);
        peek::ptr_ok(mapping) && peek::r8(mapping + 0x41) == 1
    })
}

fn is_minigame_active(base: usize) -> bool {
    let fishing = (is_action_active(base, FISHING_REEL_HORIZONTAL)
        && is_action_active(base, FISHING_REEL_VERTICAL))
        || is_action_active(base, FISHING_RESET_CAST)
        || is_action_active(base, FISHING_HOOK);
    if fishing {
        return true;
    }
    is_action_active(base, POOL_SHOOT_UD) && is_action_active(base, POOL_ADJUST_AIM_LR)
}

fn read_aim_value(base: usize) -> Option<f32> {
    let mut max_val: Option<f32> = None;
    for &id in &ON_FOOT_AIM_ACTIONS {
        let Some(action) = resolve_action_ptr(base, id) else {
            continue;
        };
        let val = peek::rf32(action + 0xD0 + 0x14);
        if val.is_finite() && (0.0..=1.1).contains(&val) {
            max_val = Some(max_val.map_or(val, |prev| prev.max(val)));
        }
    }
    max_val
}

fn is_block_locked(block: usize) -> bool {
    if !peek::ptr_ok(block) {
        return true;
    }
    let count = peek::r32(block + 0x34C);
    let s20 = peek::rf32(block + 0x20);
    let s24 = peek::rf32(block + 0x24);
    let s30 = peek::rf32(block + 0x30);
    let s34 = peek::rf32(block + 0x34);
    count == 0 || (s20 == 0.0 && s24 == 0.0) || (s30 == 0.0 && s34 == 0.0)
}

/// Reads the live `GameSnapshot` safely on the game thread inside the `LOOK_PULL` call-site hook.
pub fn snapshot(base: usize, block: usize, hid_l2_fallback: f32) -> GameSnapshot {
    let window_focused = is_window_focused();
    let player = peek::r64(base + LOCAL_PLAYER);
    let in_world = peek::ptr_ok(player);

    let mut ui_or_paused = peek::r8(base + UI_FRONTEND_ACTIVE) != 0
        || peek::r8(base + USER_PAUSE) != 0
        || peek::r8(base + MENU_PAUSE) != 0
        || peek::r8(base + SYS_PAUSE) != 0
        || peek::r32(base + EXTRA_PAUSE) != 0;

    if !ui_or_paused {
        let modal = peek::r64(base + UI_MODAL_MGR);
        if peek::ptr_ok(modal) && peek::r32(modal + 0x14) != 0 {
            ui_or_paused = true;
        }
    }

    let mut radial_wheel = false;
    if !ui_or_paused && in_world {
        if let Some((entries, count)) = hud_table(base) {
            if hud_comp_visible(base, entries, count, HUD_PAUSE_MENU)
                || hud_comp_visible(base, entries, count, HUD_SHOP_MENU)
            {
                ui_or_paused = true;
            } else if hud_comp_visible(base, entries, count, HUD_QUICK_SELECT) {
                radial_wheel = true;
            }
        }
    }

    let block_locked = is_block_locked(block);
    if !window_focused || !in_world || ui_or_paused || radial_wheel || block_locked {
        return GameSnapshot {
            window_focused,
            in_world,
            ui_or_paused,
            radial_wheel,
            own_pad: false,
            in_vehicle: false,
            block_locked,
            minigame_active: false,
            weapon: WeaponClass::Unknown,
            weapon_hash: 0,
            weapon_fire_type: 0,
            gameplay_fov_deg: None,
            aim_value: None,
            hid_l2_fallback,
        };
    }

    // Check player owns PAD_ONE and is not in any vehicle (strictly on foot).
    let gameplay_pad_fn: unsafe extern "system" fn(usize, u8) -> usize =
        unsafe { std::mem::transmute(base + GAMEPLAY_PAD_OF_PED) };
    let own_pad = unsafe { gameplay_pad_fn(player, 1) } == base + PAD_ONE;
    let vehicle_of_fn: unsafe extern "system" fn(u32) -> usize =
        unsafe { std::mem::transmute(base + VEHICLE_OF_PED) };
    let ped_id = peek::r32(player + 0x9C);
    let in_vehicle = unsafe { vehicle_of_fn(ped_id) } != 0;

    if !own_pad || in_vehicle {
        return GameSnapshot {
            window_focused,
            in_world,
            ui_or_paused,
            radial_wheel,
            own_pad,
            in_vehicle,
            block_locked,
            minigame_active: false,
            weapon: WeaponClass::Unknown,
            weapon_hash: 0,
            weapon_fire_type: 0,
            gameplay_fov_deg: None,
            aim_value: None,
            hid_l2_fallback,
        };
    }

    let weapon_info = read_weapon_info(base, player);
    let minigame_active = is_minigame_active(base);
    let gameplay_fov_deg = read_gameplay_fov(base);
    let aim_value = read_aim_value(base);

    GameSnapshot {
        window_focused,
        in_world,
        ui_or_paused,
        radial_wheel,
        own_pad,
        in_vehicle,
        block_locked,
        minigame_active,
        weapon: weapon_info.class,
        weapon_hash: weapon_info.hash,
        weapon_fire_type: weapon_info.fire_type,
        gameplay_fov_deg,
        aim_value,
        hid_l2_fallback,
    }
}
