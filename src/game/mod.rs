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

/// Weapon hashes used to distinguish firearms/throwables from unarmed/tools/melee.
pub const WEAPON_UNARMED: u32 = 0xA271_9263;
pub const WEAPON_BINOCULARS: u32 = 0x316C_3F7E;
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
    pub weapon: WeaponClass,
    pub aim_value: Option<f32>,
    pub hid_l2_fallback: f32,
}

/// Strict on-foot weapon-aiming eligibility check.
/// Never triggers in vehicles, menus, pause, weapon wheel, locked cameras, or while unarmed.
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
            weapon: WeaponClass::AimableWeapon,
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
        assert!(evaluate_aim_eligibility(&GameSnapshot { aim_value: Some(0.25), ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { aim_value: Some(0.24), ..ok }, &cfg, true));

        // Unarmed (e.g. NPC focus / dialogue) and melee must stay OFF.
        assert!(!evaluate_aim_eligibility(&GameSnapshot { weapon: WeaponClass::Unarmed, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { weapon: WeaponClass::MeleeOrGadget, ..ok }, &cfg, true));
        assert!(!evaluate_aim_eligibility(&GameSnapshot { weapon: WeaponClass::Unknown, ..ok }, &cfg, true));

        // Binoculars follow allow_binoculars setting.
        let bino = GameSnapshot { weapon: WeaponClass::Binoculars, ..ok };
        assert!(!evaluate_aim_eligibility(&bino, &cfg, true));
        assert!(evaluate_aim_eligibility(&bino, &Config { allow_binoculars: true, ..cfg }, true));

        // Vehicle strictly disables gyro even with aimable weapon & L2 = 1.0.
        assert!(!evaluate_aim_eligibility(&GameSnapshot { in_vehicle: true, ..ok }, &cfg, true));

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

        // require_weapon = false permits aiming without firearm check.
        assert!(evaluate_aim_eligibility(
            &GameSnapshot { weapon: WeaponClass::Unarmed, ..ok },
            &Config { require_weapon: false, ..cfg },
            true
        ));
    }

    #[test]
    fn weapon_classification_handles_firearms_throwables_and_tools() {
        assert_eq!(classify_weapon(WEAPON_UNARMED, 0), WeaponClass::Unarmed);
        assert_eq!(classify_weapon(0, 2), WeaponClass::Unarmed);
        assert_eq!(classify_weapon(WEAPON_BINOCULARS, 1), WeaponClass::Binoculars);
        assert_eq!(classify_weapon(0x1234_5678, 2), WeaponClass::AimableWeapon); // bullets
        assert_eq!(classify_weapon(0x1234_5678, 5), WeaponClass::AimableWeapon); // projectile/spray
        assert_eq!(classify_weapon(WEAPON_FRAG_GRENADE, 0), WeaponClass::AimableWeapon);
        assert_eq!(classify_weapon(WEAPON_MOLOTOV, 0), WeaponClass::AimableWeapon);
        assert_eq!(classify_weapon(WEAPON_DUAL_USE_KNIFE, 1), WeaponClass::AimableWeapon);
        assert_eq!(classify_weapon(0xDEAD_BEEF, 1), WeaponClass::MeleeOrGadget);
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
