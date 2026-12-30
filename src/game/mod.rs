//! GTA VI Xbox Series 1.0.2.1 offsets, aiming eligibility logic, and hook math helpers.

#[cfg(windows)]
pub mod hook;
#[cfg(windows)]
pub mod image;
#[cfg(windows)]
pub mod peek;
#[cfg(windows)]
pub mod state;

use crate::config::Config;

/// PE TimeDateStamp of GTA VI Xbox Series 1.0.2.1 (`game_scarlett_master.exe`).
pub const BUILD_TIMESTAMP: u32 = 0x6AF7_83D4;
/// Minimum SizeOfImage (original image is 0x0B06D000; some native loaders extend it).
pub const MIN_IMAGE_SIZE: u32 = 0x0B06_D000;

/// `LOOK_PULL(block, flag)` fills `LookInputBlock` with camera heading/pitch deltas (radians).
pub const LOOK_PULL: usize = 0x00E4_E3D0;
/// Offset past `LOOK_PULL` entry verified so we recognize the build even when entry is hooked (`0xE9`).
pub const LOOK_NEXT_OFFSET: usize = 18;
pub const LOOK_NEXT: [u8; 6] = [0xC5, 0xF8, 0x29, 0x7C, 0x24, 0x30];
/// The two consumer camera call sites (`camFirstPersonOrFreeCam::Update`, `camOrbitAimRigNode::Update`).
pub const LOOK_PULL_CALLS: [usize; 2] = [0x0322_0CD3, 0x0420_A142];

/// Engine millisecond clock (`u32`).
pub const ENGINE_TIME_MS: usize = 0x0ABB_EF40;

/// Live gameplay camera FOV verification signatures and globals (GTA VI 1.0.2.1).
pub const CAM_FRAME_GETTER: usize = 0x0507_3C10;
pub const CAM_FRAME_GETTER_CODE: [u8; 8] = [0x48, 0x8B, 0x05, 0xD1, 0xB0, 0x98, 0x04, 0xC3];
pub const CAM_FRAME_GLOBAL: usize = 0x099F_ECE8;
pub const CAM_FOV_LOAD: usize = 0x03CE_2089;
pub const CAM_FOV_LOAD_CODE: [u8; 8] = [0xC5, 0xFA, 0x10, 0x80, 0xD0, 0x01, 0x00, 0x00];
pub const CAM_FOV_OFFSET: usize = 0x1D0;

/// UI / pause / HUD state globals.
pub const UI_FRONTEND_ACTIVE: usize = 0x0984_8C01;
pub const USER_PAUSE: usize = 0x0ABB_E2E0;
pub const MENU_PAUSE: usize = 0x0ABB_E2E1;
pub const SYS_PAUSE: usize = 0x0744_6278;
pub const EXTRA_PAUSE: usize = 0x0745_3ED0;
pub const UI_MODAL_MGR: usize = 0x09E2_4DF8;
pub const UI_HUD_MGR: usize = 0x0999_ABD8;
pub const HUD_STD_STATE_VFN: usize = 0x04DF_8430;

/// `joaat` hashes of HUD components.
pub const HUD_QUICK_SELECT: u32 = 0x2C79_0E9C;
pub const HUD_PAUSE_MENU: u32 = 0x01C4_6AD2;
pub const HUD_SHOP_MENU: u32 = 0x4CE0_2008;

/// Player, vehicle, control pad, and action resolver.
pub const LOCAL_PLAYER: usize = 0x0AB5_6E38;
pub const PAD_ONE: usize = 0x0AB7_78D0;
pub const GAMEPLAY_PAD_OF_PED: usize = 0x0507_18B0;
pub const VEHICLE_OF_PED: usize = 0x04DD_7510;
pub const RESOLVE_ACTION: usize = 0x0501_BDD0;

/// ECS component lookup globals (`0x19` equipped weapons, `0x26` inventory).
pub const ECS_TABLE: usize = 0x0ABB_EED8;
pub const ECS_STRIDE: usize = 0x0ABB_EECC;
pub const ECS_POOLS: usize = 0x0ABB_EEE8;
pub const ECS_EQUIPPED_COMP: usize = 0x19;
pub const ECS_INVENTORY_COMP: usize = 0x26;

/// On-foot aim action IDs (`INPUT_AIM`, `INPUT_COVER_AIM`, `INPUT_ACCURATE_AIM`,
/// `INPUT_AIM_IN_AIR`, `INPUT_QUICK_THROW_AIM`).
pub const ON_FOOT_AIM_ACTIONS: [usize; 5] = [0x034, 0x057, 0x05F, 0x063, 0x06E];

/// Minigame action IDs that suppress gyro even if an aim input stays live.
pub const FISHING_RESET_CAST: usize = 0x28C;
pub const FISHING_HOOK: usize = 0x28F;
pub const FISHING_REEL_HORIZONTAL: usize = 0x292;
pub const FISHING_REEL_VERTICAL: usize = 0x293;
pub const POOL_SHOOT_UD: usize = 0x300;
pub const POOL_ADJUST_AIM_LR: usize = 0x302;

/// Weapon hashes used to distinguish firearms/throwables from unarmed/tools/melee.
pub const WEAPON_UNARMED: u32 = 0xA271_9263;
pub const WEAPON_BINOCULARS: u32 = 0x316C_3F7E;
pub const WEAPON_FLASHLIGHT: u32 = 0x44E7_75A3;
pub const WEAPON_FISHING_ROD: u32 = 0x6260_CDB7;
pub const WEAPON_FISHING_ROD_ALT: u32 = 0xCCCA_787D;
pub const WEAPON_MOLOTOV: u32 = 0x5D20_01C8;
pub const WEAPON_FLASH_GRENADE: u32 = 0x4D00_BD75;
pub const WEAPON_STICKY_BOMB: u32 = 0x29D7_F359;
pub const WEAPON_FRAG_GRENADE: u32 = 0x34C0_6751;
pub const WEAPON_DUAL_USE_KNIFE: u32 = 0x7155_CD2C;

/// High-level classification of the player's right-hand item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponClass {
    Unarmed,
    MeleeOrGadget,
    Binoculars,
    AimableWeapon,
    Unknown,
}

/// Classifies an equipped right-hand weapon from its hash and weapon info `fire_type` (`+0x370`).
pub fn classify_weapon(weapon_hash: u32, fire_type: u32) -> WeaponClass {
    if weapon_hash == WEAPON_UNARMED || weapon_hash == 0 {
        return WeaponClass::Unarmed;
    }
    if weapon_hash == WEAPON_BINOCULARS {
        return WeaponClass::Binoculars;
    }
    // Exclude non-weapon gadgets before checking fire_type (fishing rod lure casts can match 2..=5).
    if matches!(
        weapon_hash,
        WEAPON_FISHING_ROD | WEAPON_FISHING_ROD_ALT | WEAPON_FLASHLIGHT
    ) {
        return WeaponClass::MeleeOrGadget;
    }
    if matches!(
        weapon_hash,
        WEAPON_MOLOTOV | WEAPON_FLASH_GRENADE | WEAPON_STICKY_BOMB | WEAPON_FRAG_GRENADE | WEAPON_DUAL_USE_KNIFE
    ) || (2..=5).contains(&fire_type)
    {
        return WeaponClass::AimableWeapon;
    }
    WeaponClass::MeleeOrGadget
}

/// Point-in-time snapshot of game state evaluated on every camera look update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameSnapshot {
    pub window_focused: bool,
    pub in_world: bool,
    pub ui_or_paused: bool,
    pub radial_wheel: bool,
    pub own_pad: bool,
    pub in_vehicle: bool,
    pub block_locked: bool,
    pub minigame_active: bool,
    pub weapon: WeaponClass,
    pub weapon_hash: u32,
    pub weapon_fire_type: u32,
    pub gameplay_fov_deg: Option<f32>,
    pub aim_value: Option<f32>,
    pub hid_l2_fallback: f32,
}

/// Strict on-foot weapon-aiming eligibility check.
/// Never triggers in vehicles, menus, pause, weapon wheel, locked cameras, fishing/pool
/// minigames, blocked weapons, or while unarmed.
pub fn evaluate_aim_eligibility(snap: &GameSnapshot, cfg: &Config, hotkey_enabled: bool) -> bool {
    if !cfg.enabled || !hotkey_enabled {
        return false;
    }
    if !snap.window_focused
        || !snap.in_world
        || snap.ui_or_paused
        || snap.radial_wheel
        || !snap.own_pad
        || snap.in_vehicle
        || snap.block_locked
        || snap.minigame_active
        || matches!(snap.weapon_hash, WEAPON_FISHING_ROD | WEAPON_FISHING_ROD_ALT)
        || cfg.is_weapon_blocked(snap.weapon_hash)
    {
        return false;
    }
    if cfg.require_weapon {
        let weapon_ok = snap.weapon == WeaponClass::AimableWeapon
            || (cfg.allow_binoculars && snap.weapon == WeaponClass::Binoculars);
        if !weapon_ok {
            return false;
        }
    }
    let aim = snap.aim_value.unwrap_or(snap.hid_l2_fallback);
    aim.is_finite() && aim >= cfg.aim_threshold
}

/// Returns the camera zoom multiplier from `LookInputBlock +0x30 / +0x34`.
#[inline]
pub fn zoom_factor(enabled: bool, raw: f32) -> f32 {
    if enabled && raw.is_finite() && (0.02..=2.0).contains(&raw) {
        raw
    } else {
        1.0
    }
}

/// Computes optical focal-length zoom scaling from live vertical gameplay FOV (degrees):
/// `clamp((tan(fov/2) / tan(ref_fov/2)) ^ strength, min_scale, 1.0)`.
pub fn fov_zoom_factor(
    fov_deg: Option<f32>,
    ref_fov_deg: f32,
    strength: f32,
    min_scale: f32,
) -> Option<f32> {
    let fov = fov_deg?;
    if !fov.is_finite()
        || !(1.0..=170.0).contains(&fov)
        || !ref_fov_deg.is_finite()
        || !(1.0..=170.0).contains(&ref_fov_deg)
    {
        return None;
    }
    let floor = min_scale.clamp(0.02, 1.0);
    if !strength.is_finite() || strength <= 0.0 || fov >= ref_fov_deg {
        return Some(1.0);
    }
    let ratio = (fov * 0.5).to_radians().tan() / (ref_fov_deg * 0.5).to_radians().tan();
    if !ratio.is_finite() || ratio <= 0.0 {
        return None;
    }
    let scaled = ratio.powf(strength);
    scaled.is_finite().then_some(scaled.clamp(floor, 1.0))
}

/// Combines `LookInputBlock` zoom with live FOV optical scaling using `min(block_z, fov_z)`
/// so scoped sensitivity tracks real magnification without double-scaling.
pub fn effective_zoom_factor(
    cfg: &Config,
    raw_block_zoom: f32,
    gameplay_fov_deg: Option<f32>,
) -> f32 {
    if !cfg.zoom_scale {
        return 1.0;
    }
    let block_z = zoom_factor(true, raw_block_zoom);
    let floor = cfg.zoom_min_scale.clamp(0.02, 1.0);
    match fov_zoom_factor(
        gameplay_fov_deg,
        cfg.zoom_reference_fov,
        cfg.zoom_scale_strength,
        floor,
    ) {
        Some(fov_z) => block_z.min(fov_z).max(floor),
        None => block_z,
    }
}

/// Decides whether a secondary blending camera block in the same engine tick should reuse
/// the already-drained gyro delta (matching Tequila & truekeys).
#[inline]
pub fn share_latched(last_block: usize, block: usize, dt_us: u64, last_ms: u32, engine_ms: u32) -> bool {
    if last_block == 0 || block == last_block {
        return false;
    }
    dt_us < 1_500 || (engine_ms != 0 && engine_ms == last_ms && dt_us < 50_000)
}

/// Extracts the absolute target of a 5-byte `call rel32` (`0xE8`) instruction.
pub fn extract_call_target(site_addr: usize, bytes5: [u8; 5]) -> Option<usize> {
    if bytes5[0] != 0xE8 {
        return None;
    }
    let rel = i32::from_le_bytes([bytes5[1], bytes5[2], bytes5[3], bytes5[4]]);
    let next = site_addr.wrapping_add(5) as i64;
    Some(next.wrapping_add(i64::from(rel)) as usize)
}

/// Splices a 5-byte `call rel32` (`0xE8 <rel32>`) inside an 8-byte aligned qword so the patch
/// can be applied in one atomic 64-bit store without tearing live instructions.
pub fn splice_call_in_qword(orig_qword: u64, offset_in_qword: usize, rel32: i32) -> u64 {
    assert!(offset_in_qword + 5 <= 8, "call rel32 crosses 8-byte boundary");
    let mut bytes = orig_qword.to_le_bytes();
    bytes[offset_in_qword] = 0xE8;
    bytes[offset_in_qword + 1..offset_in_qword + 5].copy_from_slice(&rel32.to_le_bytes());
    u64::from_le_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_aiming_snap() -> GameSnapshot {
        GameSnapshot {
            window_focused: true,
            in_world: true,
            ui_or_paused: false,
            radial_wheel: false,
            own_pad: true,
            in_vehicle: false,
            block_locked: false,
            minigame_active: false,
            weapon: WeaponClass::AimableWeapon,
            weapon_hash: 0x32E2_EB0A,
            weapon_fire_type: 2,
            gameplay_fov_deg: Some(45.0),
            aim_value: Some(1.0),
            hid_l2_fallback: 0.0,
        }
    }

    #[test]
    fn eligibility_truth_table() {
        let cfg = Config::default();
        let ok = base_aiming_snap();

        // Valid on-foot firearm aim (including partial trigger >= threshold).
        assert!(evaluate_aim_eligibility(&ok, &cfg, true));
        assert!(evaluate_aim_eligibility(&GameSnapshot { aim_value: Some(0.05), ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { aim_value: Some(0.04), ..ok }, &cfg, true));

        // Unarmed (e.g. NPC focus / dialogue) and melee must stay OFF.
        assert!(!evaluate_aim_eligibility(&GameSnapshot { weapon: WeaponClass::Unarmed, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { weapon: WeaponClass::MeleeOrGadget, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { weapon: WeaponClass::Unknown, ..ok }, &cfg, true));

        // Binoculars follow allow_binoculars setting.
        let bino = GameSnapshot {
            weapon: WeaponClass::Binoculars,
            weapon_hash: WEAPON_BINOCULARS,
            weapon_fire_type: 1,
            ..ok
        };
        assert!(!evaluate_aim_eligibility(&bino, &cfg, true));
        assert!(evaluate_aim_eligibility(&bino, &Config { allow_binoculars: true, ..cfg }, true));

        // Vehicle strictly disables gyro even with aimable weapon & L2 = 1.0.
        assert!(!evaluate_aim_eligibility(&GameSnapshot { in_vehicle: true, ..ok }, &cfg, true));

        // Fishing rod, active minigames, and custom blocked_weapons always disable gyro
        // even if require_weapon = false.
        let no_req = Config { require_weapon: false, ..cfg };
        for rod_hash in [WEAPON_FISHING_ROD, WEAPON_FISHING_ROD_ALT] {
            let rod = GameSnapshot { weapon_hash: rod_hash, ..ok };
            assert!(!evaluate_aim_eligibility(&rod, &cfg, true));
            assert!(!evaluate_aim_eligibility(&rod, &no_req, true));
        }

        let minigame = GameSnapshot { minigame_active: true, ..ok };
        assert!(!evaluate_aim_eligibility(&minigame, &cfg, true));
        assert!(!evaluate_aim_eligibility(&minigame, &no_req, true));

        let mut blocked_weapons = [0u32; crate::config::MAX_BLOCKED_WEAPONS];
        blocked_weapons[0] = 0x32E2_EB0A;
        let blocked_cfg = Config {
            blocked_weapons,
            require_weapon: false,
            ..cfg
        };
        assert!(!evaluate_aim_eligibility(&ok, &blocked_cfg, true));
        assert!(!evaluate_aim_eligibility(&ok, &Config { blocked_weapons, ..cfg }, true));

        // UI/pause/wheel/locked/unfocused/cutscene/master switch/hotkey off all block gyro.
        assert!(!evaluate_aim_eligibility(&GameSnapshot { window_focused: false, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { in_world: false, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { ui_or_paused: true, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { radial_wheel: true, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { own_pad: false, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { block_locked: true, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&ok, &Config { enabled: false, ..cfg }, true));
        assert!(!evaluate_aim_eligibility(&ok, &cfg, false));

        // HID L2 fallback engages only when action resolution returns None.
        let no_action = GameSnapshot { aim_value: None, hid_l2_fallback: 0.9, ..ok };
        assert!(evaluate_aim_eligibility(&no_action, &cfg, true));
        let action_zero = GameSnapshot { aim_value: Some(0.0), hid_l2_fallback: 1.0, ..ok };
        assert!(!evaluate_aim_eligibility(&action_zero, &cfg, true));

        // require_weapon = false permits aiming without firearm check (non-blocked weapon).
        assert!(evaluate_aim_eligibility(
            &GameSnapshot {
                weapon: WeaponClass::Unarmed,
                weapon_hash: WEAPON_UNARMED,
                ..ok
            },
            &no_req,
            true
        ));
    }

    #[test]
    fn weapon_classification_handles_firearms_throwables_and_tools() {
        assert_eq!(classify_weapon(WEAPON_UNARMED, 0), WeaponClass::Unarmed);
        assert_eq!(classify_weapon(0, 2), WeaponClass::Unarmed);
        assert_eq!(classify_weapon(WEAPON_BINOCULARS, 1), WeaponClass::Binoculars);
        // Fishing rod & flashlight must stay MeleeOrGadget for every fire_type.
        for fire_type in 0..=5 {
            assert_eq!(classify_weapon(WEAPON_FISHING_ROD, fire_type), WeaponClass::MeleeOrGadget);
            assert_eq!(classify_weapon(WEAPON_FISHING_ROD_ALT, fire_type), WeaponClass::MeleeOrGadget);
            assert_eq!(classify_weapon(WEAPON_FLASHLIGHT, fire_type), WeaponClass::MeleeOrGadget);
        }
        assert_eq!(classify_weapon(0x1234_5678, 2), WeaponClass::AimableWeapon); // bullets
        assert_eq!(classify_weapon(0x1234_5678, 5), WeaponClass::AimableWeapon); // projectile/spray
        assert_eq!(classify_weapon(WEAPON_FRAG_GRENADE, 0), WeaponClass::AimableWeapon);
        assert_eq!(classify_weapon(WEAPON_MOLOTOV, 0), WeaponClass::AimableWeapon);
        assert_eq!(classify_weapon(WEAPON_DUAL_USE_KNIFE, 1), WeaponClass::AimableWeapon);
        assert_eq!(classify_weapon(0xDEAD_BEEF, 1), WeaponClass::MeleeOrGadget);
    }

    #[test]
    fn optical_fov_zoom_and_effective_zoom_avoid_double_scaling() {
        let cfg = Config::default();

        // Hip-fire / normal ADS at or above reference FOV stays 1.0x.
        assert_eq!(fov_zoom_factor(Some(60.0), 45.0, 1.0, 0.05), Some(1.0));
        assert_eq!(fov_zoom_factor(Some(45.0), 45.0, 1.0, 0.05), Some(1.0));

        // Optical tan(fov/2) scaling tracks magnification smoothly.
        let z35 = fov_zoom_factor(Some(35.0), 45.0, 1.0, 0.05).unwrap();
        let z22 = fov_zoom_factor(Some(22.0), 45.0, 1.0, 0.05).unwrap();
        let z12 = fov_zoom_factor(Some(12.0), 45.0, 1.0, 0.05).unwrap();
        let z6 = fov_zoom_factor(Some(6.0), 45.0, 1.0, 0.05).unwrap();
        assert!((z35 - 0.761).abs() < 0.01, "z35={z35}");
        assert!((z22 - 0.469).abs() < 0.01, "z22={z22}");
        assert!((z12 - 0.254).abs() < 0.01, "z12={z12}");
        assert!((z6 - 0.127).abs() < 0.01, "z6={z6}");

        // Extreme zoom clamps to min_scale.
        assert_eq!(fov_zoom_factor(Some(2.0), 45.0, 1.0, 0.05), Some(0.05));

        // Strength exponent shapes the curve.
        assert_eq!(fov_zoom_factor(Some(12.0), 45.0, 0.0, 0.05), Some(1.0));
        let z12_soft = fov_zoom_factor(Some(12.0), 45.0, 0.5, 0.05).unwrap();
        let z12_strong = fov_zoom_factor(Some(12.0), 45.0, 1.5, 0.05).unwrap();
        assert!(z12_soft > z12 && z12 > z12_strong);

        // Invalid / absent FOV returns None and falls back to LookInputBlock zoom.
        assert_eq!(fov_zoom_factor(None, 45.0, 1.0, 0.05), None);
        assert_eq!(fov_zoom_factor(Some(0.0), 45.0, 1.0, 0.05), None);
        assert_eq!(fov_zoom_factor(Some(f32::NAN), 45.0, 1.0, 0.05), None);
        assert_eq!(effective_zoom_factor(&cfg, 0.5, None), 0.5);

        // Non-double-scaling: min(block_z, fov_z), not block_z * fov_z.
        let z6_default = fov_zoom_factor(
            Some(6.0),
            cfg.zoom_reference_fov,
            cfg.zoom_scale_strength,
            cfg.zoom_min_scale,
        )
        .unwrap();
        let eff = effective_zoom_factor(&cfg, 0.5, Some(6.0));
        assert!((eff - z6_default).abs() < 1e-5, "expected {z6_default}, got {eff}");
        assert_eq!(effective_zoom_factor(&cfg, 0.06, Some(6.0)), 0.06);
        assert_eq!(effective_zoom_factor(&cfg, 0.03, Some(6.0)), 0.05);

        // Disabling zoom_scale returns 1.0 regardless of FOV or block zoom.
        assert_eq!(
            effective_zoom_factor(&Config { zoom_scale: false, ..cfg }, 0.5, Some(6.0)),
            1.0
        );
    }

    #[test]
    fn zoom_and_tick_latch_match_expected_bounds() {
        assert_eq!(zoom_factor(true, 0.5), 0.5);
        assert_eq!(zoom_factor(true, 0.01), 1.0);
        assert_eq!(zoom_factor(true, 2.5), 1.0);
        assert_eq!(zoom_factor(true, f32::NAN), 1.0);
        assert_eq!(zoom_factor(false, 0.25), 1.0);

        assert!(!share_latched(0, 0x2000, 100, 1000, 1000));
        assert!(!share_latched(0x2000, 0x2000, 100, 1000, 1000));
        assert!(share_latched(0x1000, 0x2000, 1_400, 0, 0));
        assert!(!share_latched(0x1000, 0x2000, 1_600, 0, 0));
        assert!(share_latched(0x1000, 0x2000, 12_000, 500, 500));
        assert!(!share_latched(0x1000, 0x2000, 12_000, 500, 516));
        assert!(!share_latched(0x1000, 0x2000, 60_000, 500, 500));
    }

    #[test]
    fn call_target_extraction_and_atomic_qword_splice() {
        let site = 0x1_4322_0CD3usize;
        let orig = 0x1_40E4_E3D0usize;
        let rel = (orig as i64 - (site as i64 + 5)) as i32;
        let mut bytes5 = [0xE8u8, 0, 0, 0, 0];
        bytes5[1..5].copy_from_slice(&rel.to_le_bytes());
        assert_eq!(extract_call_target(site, bytes5), Some(orig));
        bytes5[0] = 0xE9;
        assert_eq!(extract_call_target(site, bytes5), None);

        // Site 0x0322_0CD3 sits at offset 3 within aligned 8-byte slot 0x0322_0CD0.
        let orig_q = 0xAABB_CCDD_EEFF_1122u64;
        let patched_q = splice_call_in_qword(orig_q, 3, 0x0102_0304);
        let b = patched_q.to_le_bytes();
        assert_eq!(&b[0..3], &[0x22, 0x11, 0xFF]);
        assert_eq!(&b[3..8], &[0xE8, 0x04, 0x03, 0x02, 0x01]);
    }
}
