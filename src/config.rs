//! Configuration parsing, validation, lock-free live sharing, and hot-reloading.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

/// Embedded reference configuration written next to the DLL on first launch if absent.
pub const DEFAULT_INI: &str = include_str!("../config/palmtree_gyro.ini");

/// Maximum number of custom weapon hashes supported in `[aiming] blocked_weapons`.
pub const MAX_BLOCKED_WEAPONS: usize = 16;

/// Optional DualSense controller button used to toggle gyro aiming on/off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ControllerToggle {
    None = 0,
    #[default]
    Mute = 1,
}

impl ControllerToggle {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::None,
            1 => Self::Mute,
            _ => Self::Mute,
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" => Some(Self::None),
            "mute" | "mic_mute" | "mic" => Some(Self::Mute),
            _ => None,
        }
    }
}

/// Horizontal yaw projection mode from controller IMU axes to camera heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum YawSpace {
    #[default]
    World = 0,
    Yaw = 1,
    Roll = 2,
    Combined = 3,
}

impl YawSpace {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::World,
            1 => Self::Yaw,
            2 => Self::Roll,
            3 => Self::Combined,
            _ => Self::World,
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "world" | "world_space" | "worldspace" => Some(Self::World),
            "yaw" | "y" => Some(Self::Yaw),
            "roll" | "z" => Some(Self::Roll),
            "combined" | "both" | "yaw+roll" => Some(Self::Combined),
            _ => None,
        }
    }
}

/// Fully validated runtime configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub toggle_vk: u32,
    pub controller_toggle: ControllerToggle,
    pub debug_log: bool,

    pub sensitivity: f32,
    pub vertical_ratio: f32,
    pub yaw_space: YawSpace,
    pub zoom_scale: bool,
    pub zoom_reference_fov: f32,
    pub zoom_scale_strength: f32,
    pub zoom_min_scale: f32,
    pub invert_x: bool,
    pub invert_y: bool,
    pub deadzone_rad_s: f32,
    pub smoothing_threshold_rad_s: f32,
    pub auto_calibrate_drift: bool,

    pub aim_threshold: f32,
    pub ads_settle_ms: u32,
    pub require_weapon: bool,
    pub allow_binoculars: bool,
    pub blocked_weapons: [u32; MAX_BLOCKED_WEAPONS],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            toggle_vk: 0,
            controller_toggle: ControllerToggle::Mute,
            debug_log: false,

            sensitivity: 0.85,
            vertical_ratio: 0.55,
            yaw_space: YawSpace::World,
            zoom_scale: true,
            zoom_reference_fov: 45.0,
            zoom_scale_strength: 1.2,
            zoom_min_scale: 0.05,
            invert_x: false,
            invert_y: false,
            deadzone_rad_s: 0.02,
            smoothing_threshold_rad_s: 0.15,
            auto_calibrate_drift: true,

            aim_threshold: 0.25,
            ads_settle_ms: 40,
            require_weapon: true,
            allow_binoculars: false,
            blocked_weapons: [0; MAX_BLOCKED_WEAPONS],
        }
    }
}

impl Config {
    /// Returns `true` if `weapon_hash` appears in the user's custom `[aiming] blocked_weapons` list.
    #[inline]
    pub fn is_weapon_blocked(&self, weapon_hash: u32) -> bool {
        weapon_hash != 0 && self.blocked_weapons.contains(&weapon_hash)
    }

    /// Parses INI text, clamping out-of-range numeric settings and returning warnings
    /// for malformed values while preserving safe defaults.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut cfg = Self::default();
        let mut warnings = Vec::new();
        let mut section = String::new();

        for (line_idx, raw_line) in text.lines().enumerate() {
            let line_no = line_idx + 1;
            let trimmed = strip_comment(raw_line).trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('[') {
                if let Some(end) = rest.find(']') {
                    section = rest[..end].trim().to_ascii_lowercase();
                } else {
                    warnings.push(format!("line {line_no}: malformed section header '{trimmed}'"));
                }
                continue;
            }
            let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
                warnings.push(format!("line {line_no}: expected key = value, got '{trimmed}'"));
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim();

            match (section.as_str(), key.as_str()) {
                ("general", "enabled") => parse_bool_field(val, &mut cfg.enabled, line_no, &key, &mut warnings),
                ("general", "toggle_vk") => {
                    match parse_u32_auto_radix(val) {
                        Some(v) => cfg.toggle_vk = clamp_warn_u32(v, 0, 0xFF, line_no, &key, &mut warnings),
                        None => warnings.push(format!("line {line_no}: invalid toggle_vk '{val}'")),
                    }
                }
                ("general", "controller_toggle") => match ControllerToggle::parse(val) {
                    Some(mode) => cfg.controller_toggle = mode,
                    None => warnings.push(format!(
                        "line {line_no}: invalid controller_toggle '{val}' (expected mute or none)"
                    )),
                },
                ("general", "debug_log") => parse_bool_field(val, &mut cfg.debug_log, line_no, &key, &mut warnings),

                ("gyro", "sensitivity") => parse_f32_clamped(val, &mut cfg.sensitivity, 0.05, 20.0, line_no, &key, &mut warnings),
                ("gyro", "vertical_ratio") => parse_f32_clamped(val, &mut cfg.vertical_ratio, 0.10, 4.0, line_no, &key, &mut warnings),
                ("gyro", "yaw_space") => match YawSpace::parse(val) {
                    Some(space) => cfg.yaw_space = space,
                    None => warnings.push(format!("line {line_no}: invalid yaw_space '{val}' (expected world, yaw, roll, or combined)")),
                },
                ("gyro", "zoom_scale") => parse_bool_field(val, &mut cfg.zoom_scale, line_no, &key, &mut warnings),
                ("gyro", "zoom_reference_fov") => parse_f32_clamped(val, &mut cfg.zoom_reference_fov, 20.0, 90.0, line_no, &key, &mut warnings),
                ("gyro", "zoom_scale_strength") => parse_f32_clamped(val, &mut cfg.zoom_scale_strength, 0.0, 2.0, line_no, &key, &mut warnings),
                ("gyro", "zoom_min_scale") => parse_f32_clamped(val, &mut cfg.zoom_min_scale, 0.02, 1.0, line_no, &key, &mut warnings),
                ("gyro", "invert_x") => parse_bool_field(val, &mut cfg.invert_x, line_no, &key, &mut warnings),
                ("gyro", "invert_y") => parse_bool_field(val, &mut cfg.invert_y, line_no, &key, &mut warnings),
                ("gyro", "deadzone_rad_s") => parse_f32_clamped(val, &mut cfg.deadzone_rad_s, 0.0, 0.50, line_no, &key, &mut warnings),
                ("gyro", "smoothing_threshold_rad_s") => parse_f32_clamped(val, &mut cfg.smoothing_threshold_rad_s, 0.0, 1.0, line_no, &key, &mut warnings),
                ("gyro", "auto_calibrate_drift") => parse_bool_field(val, &mut cfg.auto_calibrate_drift, line_no, &key, &mut warnings),

                ("aiming", "aim_threshold") => parse_f32_clamped(val, &mut cfg.aim_threshold, 0.05, 1.0, line_no, &key, &mut warnings),
                ("aiming", "ads_settle_ms") => {
                    match val.parse::<u32>() {
                        Ok(v) => cfg.ads_settle_ms = clamp_warn_u32(v, 0, 200, line_no, &key, &mut warnings),
                        Err(_) => warnings.push(format!("line {line_no}: invalid ads_settle_ms '{val}'")),
                    }
                }
                ("aiming", "require_weapon") => parse_bool_field(val, &mut cfg.require_weapon, line_no, &key, &mut warnings),
                ("aiming", "allow_binoculars") => parse_bool_field(val, &mut cfg.allow_binoculars, line_no, &key, &mut warnings),
                ("aiming", "blocked_weapons") => {
                    cfg.blocked_weapons = parse_blocked_weapons(val, line_no, &mut warnings);
                }

                _ => {
                    // Forward-compatible: ignore unknown sections/keys without erroring.
                }
            }
        }

        (cfg, warnings)
    }
}

/// Lock-free atomic snapshot of `Config` so the game thread's camera hook never blocks.
pub struct SharedConfig {
    enabled: AtomicBool,
    toggle_vk: AtomicU32,
    controller_toggle: AtomicU8,
    debug_log: AtomicBool,

    sensitivity: AtomicU32,
    vertical_ratio: AtomicU32,
    yaw_space: AtomicU8,
    zoom_scale: AtomicBool,
    zoom_reference_fov: AtomicU32,
    zoom_scale_strength: AtomicU32,
    zoom_min_scale: AtomicU32,
    invert_x: AtomicBool,
    invert_y: AtomicBool,
    deadzone_rad_s: AtomicU32,
    smoothing_threshold_rad_s: AtomicU32,
    auto_calibrate_drift: AtomicBool,

    aim_threshold: AtomicU32,
    ads_settle_ms: AtomicU32,
    require_weapon: AtomicBool,
    allow_binoculars: AtomicBool,
    blocked_weapons: [AtomicU32; MAX_BLOCKED_WEAPONS],
}

impl SharedConfig {
    pub const fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            toggle_vk: AtomicU32::new(0),
            controller_toggle: AtomicU8::new(ControllerToggle::Mute as u8),
            debug_log: AtomicBool::new(false),

            sensitivity: AtomicU32::new(0.85f32.to_bits()),
            vertical_ratio: AtomicU32::new(0.55f32.to_bits()),
            yaw_space: AtomicU8::new(YawSpace::World as u8),
            zoom_scale: AtomicBool::new(true),
            zoom_reference_fov: AtomicU32::new(45.0f32.to_bits()),
            zoom_scale_strength: AtomicU32::new(1.2f32.to_bits()),
            zoom_min_scale: AtomicU32::new(0.05f32.to_bits()),
            invert_x: AtomicBool::new(false),
            invert_y: AtomicBool::new(false),
            deadzone_rad_s: AtomicU32::new(0.02f32.to_bits()),
            smoothing_threshold_rad_s: AtomicU32::new(0.15f32.to_bits()),
            auto_calibrate_drift: AtomicBool::new(true),

            aim_threshold: AtomicU32::new(0.25f32.to_bits()),
            ads_settle_ms: AtomicU32::new(40),
            require_weapon: AtomicBool::new(true),
            allow_binoculars: AtomicBool::new(false),
            blocked_weapons: [const { AtomicU32::new(0) }; MAX_BLOCKED_WEAPONS],
        }
    }

    pub fn store(&self, cfg: &Config) {
        self.enabled.store(cfg.enabled, Ordering::Relaxed);
        self.toggle_vk.store(cfg.toggle_vk, Ordering::Relaxed);
        self.controller_toggle.store(cfg.controller_toggle as u8, Ordering::Relaxed);
        self.debug_log.store(cfg.debug_log, Ordering::Relaxed);

        self.sensitivity.store(cfg.sensitivity.to_bits(), Ordering::Relaxed);
        self.vertical_ratio.store(cfg.vertical_ratio.to_bits(), Ordering::Relaxed);
        self.yaw_space.store(cfg.yaw_space as u8, Ordering::Relaxed);
        self.zoom_scale.store(cfg.zoom_scale, Ordering::Relaxed);
        self.zoom_reference_fov.store(cfg.zoom_reference_fov.to_bits(), Ordering::Relaxed);
        self.zoom_scale_strength.store(cfg.zoom_scale_strength.to_bits(), Ordering::Relaxed);
        self.zoom_min_scale.store(cfg.zoom_min_scale.to_bits(), Ordering::Relaxed);
        self.invert_x.store(cfg.invert_x, Ordering::Relaxed);
        self.invert_y.store(cfg.invert_y, Ordering::Relaxed);
        self.deadzone_rad_s.store(cfg.deadzone_rad_s.to_bits(), Ordering::Relaxed);
        self.smoothing_threshold_rad_s.store(cfg.smoothing_threshold_rad_s.to_bits(), Ordering::Relaxed);
        self.auto_calibrate_drift.store(cfg.auto_calibrate_drift, Ordering::Relaxed);

        self.aim_threshold.store(cfg.aim_threshold.to_bits(), Ordering::Relaxed);
        self.ads_settle_ms.store(cfg.ads_settle_ms, Ordering::Relaxed);
        self.require_weapon.store(cfg.require_weapon, Ordering::Relaxed);
        self.allow_binoculars.store(cfg.allow_binoculars, Ordering::Relaxed);
        for (slot, &hash) in self.blocked_weapons.iter().zip(cfg.blocked_weapons.iter()) {
            slot.store(hash, Ordering::Relaxed);
        }
    }

    pub fn load(&self) -> Config {
        let mut blocked_weapons = [0u32; MAX_BLOCKED_WEAPONS];
        for (dst, slot) in blocked_weapons.iter_mut().zip(self.blocked_weapons.iter()) {
            *dst = slot.load(Ordering::Relaxed);
        }
        Config {
            enabled: self.enabled.load(Ordering::Relaxed),
            toggle_vk: self.toggle_vk.load(Ordering::Relaxed),
            controller_toggle: ControllerToggle::from_u8(self.controller_toggle.load(Ordering::Relaxed)),
            debug_log: self.debug_log.load(Ordering::Relaxed),

            sensitivity: f32::from_bits(self.sensitivity.load(Ordering::Relaxed)),
            vertical_ratio: f32::from_bits(self.vertical_ratio.load(Ordering::Relaxed)),
            yaw_space: YawSpace::from_u8(self.yaw_space.load(Ordering::Relaxed)),
            zoom_scale: self.zoom_scale.load(Ordering::Relaxed),
            zoom_reference_fov: f32::from_bits(self.zoom_reference_fov.load(Ordering::Relaxed)),
            zoom_scale_strength: f32::from_bits(self.zoom_scale_strength.load(Ordering::Relaxed)),
            zoom_min_scale: f32::from_bits(self.zoom_min_scale.load(Ordering::Relaxed)),
            invert_x: self.invert_x.load(Ordering::Relaxed),
            invert_y: self.invert_y.load(Ordering::Relaxed),
            deadzone_rad_s: f32::from_bits(self.deadzone_rad_s.load(Ordering::Relaxed)),
            smoothing_threshold_rad_s: f32::from_bits(self.smoothing_threshold_rad_s.load(Ordering::Relaxed)),
            auto_calibrate_drift: self.auto_calibrate_drift.load(Ordering::Relaxed),

            aim_threshold: f32::from_bits(self.aim_threshold.load(Ordering::Relaxed)),
            ads_settle_ms: self.ads_settle_ms.load(Ordering::Relaxed),
            require_weapon: self.require_weapon.load(Ordering::Relaxed),
            allow_binoculars: self.allow_binoculars.load(Ordering::Relaxed),
            blocked_weapons,
        }
    }
}

impl Default for SharedConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Global live configuration shared between the background watcher, HID threads, and camera hook.
pub static LIVE_CONFIG: SharedConfig = SharedConfig::new();

fn strip_comment(line: &str) -> &str {
    // Strip ';' or '#' comments (INI files use both conventions).
    line.split([';', '#']).next().unwrap_or("")
}

fn parse_bool(val: &str) -> Option<bool> {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_bool_field(val: &str, out: &mut bool, line_no: usize, key: &str, warnings: &mut Vec<String>) {
    match parse_bool(val) {
        Some(b) => *out = b,
        None => warnings.push(format!("line {line_no}: invalid boolean for {key}: '{val}'")),
    }
}

fn parse_f32_clamped(
    val: &str,
    out: &mut f32,
    min: f32,
    max: f32,
    line_no: usize,
    key: &str,
    warnings: &mut Vec<String>,
) {
    match val.parse::<f32>() {
        Ok(v) if v.is_finite() => {
            let clamped = v.clamp(min, max);
            if (clamped - v).abs() > f32::EPSILON {
                warnings.push(format!("line {line_no}: {key}={v} out of range [{min}, {max}], clamped to {clamped}"));
            }
            *out = clamped;
        }
        _ => warnings.push(format!("line {line_no}: invalid number for {key}: '{val}'")),
    }
}

fn parse_u32_auto_radix(val: &str) -> Option<u32> {
    let s = val.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u32>().ok()
    }
}

fn clamp_warn_u32(v: u32, min: u32, max: u32, line_no: usize, key: &str, warnings: &mut Vec<String>) -> u32 {
    let clamped = v.clamp(min, max);
    if clamped != v {
        warnings.push(format!("line {line_no}: {key}={v} out of range [{min}, {max}], clamped to {clamped}"));
    }
    clamped
}

fn parse_blocked_weapons(val: &str, line_no: usize, warnings: &mut Vec<String>) -> [u32; MAX_BLOCKED_WEAPONS] {
    let mut out = [0u32; MAX_BLOCKED_WEAPONS];
    let mut len = 0usize;
    let mut overflow_warned = false;

    for token in val.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
        if token.is_empty() {
            continue;
        }
        let Some(hash) = parse_u32_auto_radix(token) else {
            warnings.push(format!("line {line_no}: invalid blocked_weapons hash '{token}'"));
            continue;
        };
        if hash == 0 {
            warnings.push(format!("line {line_no}: ignoring blocked_weapons hash 0"));
            continue;
        }
        if out[..len].contains(&hash) {
            continue;
        }
        if len >= MAX_BLOCKED_WEAPONS {
            if !overflow_warned {
                warnings.push(format!(
                    "line {line_no}: blocked_weapons exceeds {MAX_BLOCKED_WEAPONS} entries; ignoring extra hashes"
                ));
                overflow_warned = true;
            }
            continue;
        }
        out[len] = hash;
        len += 1;
    }

    out
}

/// Watches `palmtree_gyro.ini` beside the DLL on a background thread and updates [`LIVE_CONFIG`].
#[cfg(windows)]
pub mod watcher {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime};

    use super::{Config, DEFAULT_INI, LIVE_CONFIG};
    use crate::log;

    const POLL_INTERVAL: Duration = Duration::from_secs(1);

    pub struct ConfigWatcher {
        path: PathBuf,
        last_poll: Option<Instant>,
        last_meta: Option<(Option<SystemTime>, u64)>,
    }

    impl ConfigWatcher {
        /// Creates a watcher for `<dir>/palmtree_gyro.ini`, writing the default file if absent,
        /// and performs the initial load into [`LIVE_CONFIG`].
        pub fn init(dir: &Path) -> Self {
            let path = dir.join("palmtree_gyro.ini");
            if !path.exists() {
                if let Err(e) = fs::write(&path, DEFAULT_INI) {
                    log::warn(&format!("config: could not write default {}: {e}", path.display()));
                } else {
                    log::info(&format!("config: created default {}", path.display()));
                }
            }
            let mut watcher = Self {
                path,
                last_poll: None,
                last_meta: None,
            };
            watcher.reload(true);
            watcher
        }

        /// Checks file metadata if at least 1 second has elapsed since the previous poll.
        pub fn poll(&mut self) {
            let now = Instant::now();
            if self.last_poll.is_some_and(|t| now.duration_since(t) < POLL_INTERVAL) {
                return;
            }
            self.last_poll = Some(now);
            let meta = match fs::metadata(&self.path) {
                Ok(m) => (m.modified().ok(), m.len()),
                Err(_) => return,
            };
            if self.last_meta == Some(meta) {
                return;
            }
            self.reload(false);
        }

        fn reload(&mut self, initial: bool) {
            let meta = fs::metadata(&self.path).ok().map(|m| (m.modified().ok(), m.len()));
            match fs::read_to_string(&self.path) {
                Ok(text) => {
                    let (cfg, warnings) = Config::parse(&text);
                    for w in warnings {
                        log::warn(&format!("config: {w}"));
                    }
                    LIVE_CONFIG.store(&cfg);
                    log::set_debug(cfg.debug_log);
                    self.last_meta = meta;
                    let verb = if initial { "loaded" } else { "reloaded" };
                    let blocked_count = cfg.blocked_weapons.iter().filter(|&&h| h != 0).count();
                    log::info(&format!(
                        "config: {verb} {} (enabled={}, sens={:.2}, v_ratio={:.2}, yaw={:?}, zoom={}, zoom_fov={:.1}, zoom_str={:.2}, zoom_min={:.2}, inv=({},{}), dz={:.3}, smooth={:.3}, drift={}, aim_thr={:.2}, settle={}ms, req_wpn={}, bino={}, blocked={}, pad_toggle={:?}, toggle_vk=0x{:02X})",
                        self.path.display(),
                        cfg.enabled,
                        cfg.sensitivity,
                        cfg.vertical_ratio,
                        cfg.yaw_space,
                        cfg.zoom_scale,
                        cfg.zoom_reference_fov,
                        cfg.zoom_scale_strength,
                        cfg.zoom_min_scale,
                        cfg.invert_x,
                        cfg.invert_y,
                        cfg.deadzone_rad_s,
                        cfg.smoothing_threshold_rad_s,
                        cfg.auto_calibrate_drift,
                        cfg.aim_threshold,
                        cfg.ads_settle_ms,
                        cfg.require_weapon,
                        cfg.allow_binoculars,
                        blocked_count,
                        cfg.controller_toggle,
                        cfg.toggle_vk,
                    ));
                }
                Err(e) => {
                    if initial {
                        LIVE_CONFIG.store(&Config::default());
                    }
                    log::warn(&format!("config: could not read {}: {e}", self.path.display()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ini_parses_cleanly_with_no_warnings() {
        let (cfg, warnings) = Config::parse(DEFAULT_INI);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(cfg, Config::default());
        assert_eq!(cfg.controller_toggle, ControllerToggle::Mute);
    }

    #[test]
    fn v1_ini_without_new_keys_remains_backwards_compatible() {
        let v1_ini = "
            [general]
            enabled = true
            toggle_vk = 0
            debug_log = false
            [gyro]
            sensitivity = 1.8
            vertical_ratio = 0.85
            yaw_space = world
            zoom_scale = true
            [aiming]
            aim_threshold = 0.25
            ads_settle_ms = 40
            require_weapon = true
            allow_binoculars = false
        ";
        let (cfg, warnings) = Config::parse(v1_ini);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!((cfg.sensitivity - 1.8).abs() < 1e-6);
        assert_eq!(cfg.controller_toggle, ControllerToggle::Mute);
        assert_eq!(cfg.zoom_reference_fov, 45.0);
        assert_eq!(cfg.zoom_scale_strength, 1.2);
        assert_eq!(cfg.zoom_min_scale, 0.05);
        assert_eq!(cfg.blocked_weapons, [0; MAX_BLOCKED_WEAPONS]);
    }

    #[test]
    fn parse_overrides_comments_hex_vk_and_yaw_modes() {
        let ini = "
            # top hash comment
            [general]
            enabled = false ; inline comment
            toggle_vk = 0x76
            controller_toggle = none
            debug_log = yes

            [gyro]
            sensitivity = 2.25
            vertical_ratio = 0.70
            yaw_space = roll
            zoom_scale = off
            zoom_reference_fov = 50.0
            zoom_scale_strength = 1.25
            zoom_min_scale = 0.08
            invert_x = 1
            invert_y = true
            deadzone_rad_s = 0.04
            smoothing_threshold_rad_s = 0.25
            auto_calibrate_drift = no

            [aiming]
            aim_threshold = 0.50
            ads_settle_ms = 80
            require_weapon = 0
            allow_binoculars = true
            blocked_weapons = 0x12345678, 305419896 0xABCDEF01

            [future_section]
            unknown_key = whatever
        ";
        let (cfg, warnings) = Config::parse(ini);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!(!cfg.enabled);
        assert_eq!(cfg.toggle_vk, 0x76);
        assert_eq!(cfg.controller_toggle, ControllerToggle::None);
        assert!(cfg.debug_log);
        assert!((cfg.sensitivity - 2.25).abs() < 1e-6);
        assert!((cfg.vertical_ratio - 0.70).abs() < 1e-6);
        assert_eq!(cfg.yaw_space, YawSpace::Roll);
        assert!(!cfg.zoom_scale);
        assert!((cfg.zoom_reference_fov - 50.0).abs() < 1e-6);
        assert!((cfg.zoom_scale_strength - 1.25).abs() < 1e-6);
        assert!((cfg.zoom_min_scale - 0.08).abs() < 1e-6);
        assert!(cfg.invert_x);
        assert!(cfg.invert_y);
        assert!((cfg.deadzone_rad_s - 0.04).abs() < 1e-6);
        assert!((cfg.smoothing_threshold_rad_s - 0.25).abs() < 1e-6);
        assert!(!cfg.auto_calibrate_drift);
        assert!((cfg.aim_threshold - 0.50).abs() < 1e-6);
        assert_eq!(cfg.ads_settle_ms, 80);
        assert!(!cfg.require_weapon);
        assert!(cfg.allow_binoculars);
        assert!(cfg.is_weapon_blocked(0x1234_5678));
        assert!(cfg.is_weapon_blocked(0xABCD_EF01));
        assert!(!cfg.is_weapon_blocked(0));
        assert_eq!(cfg.blocked_weapons[0], 0x1234_5678);
        assert_eq!(cfg.blocked_weapons[1], 0xABCD_EF01);
        assert_eq!(cfg.blocked_weapons[2], 0);
    }

    #[test]
    fn blocked_weapons_validates_dedups_and_truncates() {
        let mut tokens = vec!["0x0".to_string(), "not_a_hash".to_string(), "0x1111".to_string(), "0x1111".to_string()];
        for i in 1..=18u32 {
            tokens.push(format!("{:#x}", 0x2000 + i));
        }
        let ini = format!("[aiming]\nblocked_weapons = {}\n", tokens.join(", "));
        let (cfg, warnings) = Config::parse(&ini);
        assert_eq!(warnings.len(), 3, "warnings: {warnings:?}");
        assert!(cfg.is_weapon_blocked(0x1111));
        assert!(cfg.is_weapon_blocked(0x200F));
        assert!(!cfg.is_weapon_blocked(0x2010));
        assert!(!cfg.is_weapon_blocked(0x2012));

        // Empty value clears with no warnings.
        let (cleared, w2) = Config::parse("[aiming]\nblocked_weapons =\n");
        assert!(w2.is_empty(), "warnings: {w2:?}");
        assert_eq!(cleared.blocked_weapons, [0; MAX_BLOCKED_WEAPONS]);
    }

    #[test]
    fn out_of_range_values_clamp_and_emit_warnings() {
        let ini = "
            [general]
            toggle_vk = 999
            [gyro]
            sensitivity = 99.0
            vertical_ratio = 0.01
            zoom_reference_fov = 120.0
            zoom_scale_strength = 5.0
            zoom_min_scale = 0.001
            deadzone_rad_s = -1.0
            smoothing_threshold_rad_s = 5.0
            [aiming]
            aim_threshold = 0.0
            ads_settle_ms = 500
        ";
        let (cfg, warnings) = Config::parse(ini);
        assert_eq!(warnings.len(), 10, "warnings: {warnings:?}");
        assert_eq!(cfg.toggle_vk, 0xFF);
        assert_eq!(cfg.sensitivity, 20.0);
        assert_eq!(cfg.vertical_ratio, 0.10);
        assert_eq!(cfg.zoom_reference_fov, 90.0);
        assert_eq!(cfg.zoom_scale_strength, 2.0);
        assert_eq!(cfg.zoom_min_scale, 0.02);
        assert_eq!(cfg.deadzone_rad_s, 0.0);
        assert_eq!(cfg.smoothing_threshold_rad_s, 1.0);
        assert_eq!(cfg.aim_threshold, 0.05);
        assert_eq!(cfg.ads_settle_ms, 200);
    }

    #[test]
    fn invalid_values_keep_defaults_and_warn() {
        let ini = "
            [general]
            enabled = maybe
            toggle_vk = xyz
            controller_toggle = touchpad
            [gyro]
            sensitivity = NaN
            yaw_space = diagonal
            [aiming]
            ads_settle_ms = fast
            malformed line without equals
        ";
        let (cfg, warnings) = Config::parse(ini);
        assert_eq!(cfg, Config::default());
        assert_eq!(warnings.len(), 7, "warnings: {warnings:?}");
    }

    #[test]
    fn shared_config_roundtrips_atomically() {
        let shared = SharedConfig::new();
        let mut blocked_weapons = [0u32; MAX_BLOCKED_WEAPONS];
        blocked_weapons[0] = 0xDEAD_BEEF;
        blocked_weapons[15] = 0xCAFE_BABE;
        let custom = Config {
            enabled: false,
            toggle_vk: 0x77,
            controller_toggle: ControllerToggle::None,
            debug_log: true,
            sensitivity: 3.1,
            vertical_ratio: 1.2,
            yaw_space: YawSpace::Combined,
            zoom_scale: false,
            zoom_reference_fov: 38.5,
            zoom_scale_strength: 0.75,
            zoom_min_scale: 0.12,
            invert_x: true,
            invert_y: true,
            deadzone_rad_s: 0.05,
            smoothing_threshold_rad_s: 0.3,
            auto_calibrate_drift: false,
            aim_threshold: 0.6,
            ads_settle_ms: 55,
            require_weapon: false,
            allow_binoculars: true,
            blocked_weapons,
        };
        shared.store(&custom);
        assert_eq!(shared.load(), custom);
    }
}
