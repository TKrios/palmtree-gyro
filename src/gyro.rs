//! Gyro DSP pipeline (gravity estimation, drift auto-zero, world-space projection,
//! deadzone, soft tiered smoothing, ADS settle gate) and lock-free delta handoff.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::{Config, YawSpace};
use crate::dualsense::ImuSample;

const GRAVITY_ALPHA: f32 = 0.08;
const MAX_ACCEL_G: f32 = 4.0;
const MIN_GRAVITY_NORM: f32 = 0.5;

const DRIFT_STILL_GYRO_RAD_S: f32 = 0.045;
const DRIFT_ACCEL_TOL_G: f32 = 0.15;
const DRIFT_SETTLE_TIME_S: f32 = 0.5;
const DRIFT_EMA_ALPHA: f32 = 0.005;
const DRIFT_MAX_BIAS_RAD_S: f32 = 0.08;

const MAX_SAMPLE_DELTA_RAD: f32 = 0.5;
const URAD_PER_RAD: f64 = 1_000_000.0;

/// Global lock-free gyro delta accumulator between the HID reader thread(s) and game camera hook.
pub static ATOMIC_DELTA: AtomicGyroDelta = AtomicGyroDelta::new();

/// Low-pass filter tracking the controller's gravity (world-up) vector.
#[derive(Clone, Copy, Debug)]
pub struct GravityFilter {
    g: [f32; 3],
}

impl Default for GravityFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl GravityFilter {
    pub const fn new() -> Self {
        // DualSense/SDL +Y points upward when held flat.
        Self { g: [0.0, 1.0, 0.0] }
    }

    pub fn update(&mut self, accel_g: [f32; 3]) -> [f32; 3] {
        for i in 0..3 {
            let a = accel_g[i];
            let clamped = if a.is_finite() {
                a.clamp(-MAX_ACCEL_G, MAX_ACCEL_G)
            } else {
                self.g[i]
            };
            self.g[i] += GRAVITY_ALPHA * (clamped - self.g[i]);
            if !self.g[i].is_finite() {
                self.g[i] = if i == 1 { 1.0 } else { 0.0 };
            }
        }
        let norm = (self.g[0] * self.g[0] + self.g[1] * self.g[1] + self.g[2] * self.g[2]).sqrt();
        if norm > MIN_GRAVITY_NORM && norm.is_finite() {
            [self.g[0] / norm, self.g[1] / norm, self.g[2] / norm]
        } else {
            [0.0, 1.0, 0.0]
        }
    }
}

/// Stationary zero-rate gyro bias tracker to eliminate slow temperature/firmware drift.
#[derive(Clone, Copy, Debug, Default)]
pub struct DriftTracker {
    bias: [f32; 3],
    still_time_s: f32,
}

impl DriftTracker {
    pub const fn new() -> Self {
        Self {
            bias: [0.0; 3],
            still_time_s: 0.0,
        }
    }

    pub fn apply(
        &mut self,
        raw_gyro: [f32; 3],
        accel_g: [f32; 3],
        dt_s: f32,
        enabled: bool,
        allow_adapt: bool,
    ) -> [f32; 3] {
        if !enabled {
            self.still_time_s = 0.0;
            return raw_gyro;
        }
        if !allow_adapt {
            self.still_time_s = 0.0;
        } else {
            let gyro_mag = vec_norm(raw_gyro);
            let accel_mag = vec_norm(accel_g);
            let is_still = gyro_mag.is_finite()
                && accel_mag.is_finite()
                && gyro_mag < DRIFT_STILL_GYRO_RAD_S
                && (accel_mag - 1.0).abs() < DRIFT_ACCEL_TOL_G;

            if is_still {
                self.still_time_s = (self.still_time_s + dt_s.max(0.0)).min(10.0);
                if self.still_time_s >= DRIFT_SETTLE_TIME_S {
                    for i in 0..3 {
                        self.bias[i] = (self.bias[i] + DRIFT_EMA_ALPHA * (raw_gyro[i] - self.bias[i]))
                            .clamp(-DRIFT_MAX_BIAS_RAD_S, DRIFT_MAX_BIAS_RAD_S);
                    }
                }
            } else {
                self.still_time_s = 0.0;
            }
        }

        [
            raw_gyro[0] - self.bias[0],
            raw_gyro[1] - self.bias[1],
            raw_gyro[2] - self.bias[2],
        ]
    }

    pub fn bias(&self) -> [f32; 3] {
        self.bias
    }
}

#[inline]
fn vec_norm(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// Projects controller angular velocity `[pitch_x, yaw_y, roll_z]` (rad/s) into
/// camera `(yaw_rate, pitch_rate)` (rad/s), matching RAGE axes (`+dh` left, `+dp` up).
pub fn project_rates(gyro: [f32; 3], up: [f32; 3], space: YawSpace) -> (f32, f32) {
    let yaw_rate = match space {
        YawSpace::World => gyro[0] * up[0] + gyro[1] * up[1] + gyro[2] * up[2],
        YawSpace::Yaw => gyro[1],
        YawSpace::Roll => gyro[2],
        YawSpace::Combined => gyro[1] + gyro[2],
    };
    (yaw_rate, gyro[0])
}

/// Continuous subtracted deadzone (no sudden step jump at threshold).
#[inline]
pub fn apply_deadzone(v: f32, dz: f32) -> f32 {
    if dz <= 0.0 {
        return v;
    }
    if v.abs() <= dz {
        0.0
    } else {
        v - v.signum() * dz
    }
}

/// 4-sample soft tiered smoother: averages fine jitter below `threshold` while passing
/// fast intentional flicks through raw (zero added latency).
#[derive(Clone, Copy, Debug, Default)]
pub struct SoftTieredSmoother {
    hist_yaw: [f32; 4],
    hist_pitch: [f32; 4],
    idx: usize,
}

impl SoftTieredSmoother {
    pub const fn new() -> Self {
        Self {
            hist_yaw: [0.0; 4],
            hist_pitch: [0.0; 4],
            idx: 0,
        }
    }

    pub fn reset(&mut self) {
        self.hist_yaw = [0.0; 4];
        self.hist_pitch = [0.0; 4];
        self.idx = 0;
    }

    pub fn filter(&mut self, yaw: f32, pitch: f32, threshold: f32) -> (f32, f32) {
        let slot = self.idx & 3;
        self.idx = self.idx.wrapping_add(1);
        self.hist_yaw[slot] = yaw;
        self.hist_pitch[slot] = pitch;

        if threshold <= 0.0 {
            return (yaw, pitch);
        }
        (
            smooth_axis(&self.hist_yaw, yaw, threshold),
            smooth_axis(&self.hist_pitch, pitch, threshold),
        )
    }
}

#[inline]
fn smooth_axis(hist: &[f32; 4], w: f32, thr: f32) -> f32 {
    let avg = 0.25 * (hist[0] + hist[1] + hist[2] + hist[3]);
    let half = 0.5 * thr;
    let k = ((w.abs() - half) / half).clamp(0.0, 1.0);
    w * k + avg * (1.0 - k)
}

/// Tracks ADS rising edges and enforces `ads_settle_ms` before emitting gyro deltas.
#[derive(Clone, Copy, Debug, Default)]
pub struct AimGate {
    was_aiming: bool,
    settle_until_us: u64,
}

impl AimGate {
    pub const fn new() -> Self {
        Self {
            was_aiming: false,
            settle_until_us: 0,
        }
    }

    /// Returns `(can_emit, just_entered_aim)`.
    pub fn step(&mut self, aiming: bool, now_us: u64, settle_ms: u32) -> (bool, bool) {
        if !aiming {
            self.was_aiming = false;
            self.settle_until_us = 0;
            return (false, false);
        }
        if !self.was_aiming {
            self.was_aiming = true;
            let settle_us = u64::from(settle_ms) * 1000;
            self.settle_until_us = now_us.saturating_add(settle_us);
            if settle_us > 0 {
                return (false, true);
            }
            return (true, true);
        }
        (now_us >= self.settle_until_us, false)
    }
}

/// Complete per-controller gyro processing state.
#[derive(Clone, Copy, Debug, Default)]
pub struct GyroProcessor {
    pub gravity: GravityFilter,
    pub drift: DriftTracker,
    pub smoother: SoftTieredSmoother,
    pub gate: AimGate,
}

impl GyroProcessor {
    pub const fn new() -> Self {
        Self {
            gravity: GravityFilter::new(),
            drift: DriftTracker::new(),
            smoother: SoftTieredSmoother::new(),
            gate: AimGate::new(),
        }
    }

    /// Processes a single calibrated IMU sample. Gravity & drift estimators always run so
    /// aiming engages with warm, zeroed filters; camera deltas are emitted only when
    /// `aiming` is active and past `ads_settle_ms`.
    pub fn process_sample(
        &mut self,
        sample: &ImuSample,
        cfg: &Config,
        aiming: bool,
        now_us: u64,
    ) -> Option<(f32, f32)> {
        let up = self.gravity.update(sample.accel_g);
        let gyro = self.drift.apply(
            sample.gyro_rad_s,
            sample.accel_g,
            sample.dt_s,
            cfg.auto_calibrate_drift,
            !aiming,
        );

        let (can_emit, entered) = self.gate.step(aiming, now_us, cfg.ads_settle_ms);
        if entered || !aiming {
            self.smoother.reset();
        }
        if !can_emit {
            return None;
        }

        let (raw_yaw, raw_pitch) = project_rates(gyro, up, cfg.yaw_space);
        let dz_yaw = apply_deadzone(raw_yaw, cfg.deadzone_rad_s);
        let dz_pitch = apply_deadzone(raw_pitch, cfg.deadzone_rad_s);
        let (yaw_rate, pitch_rate) = self
            .smoother
            .filter(dz_yaw, dz_pitch, cfg.smoothing_threshold_rad_s);

        let x_sign = if cfg.invert_x { -1.0 } else { 1.0 };
        let y_sign = if cfg.invert_y { -1.0 } else { 1.0 };
        let dh = (yaw_rate * cfg.sensitivity * sample.dt_s * x_sign)
            .clamp(-MAX_SAMPLE_DELTA_RAD, MAX_SAMPLE_DELTA_RAD);
        let dp = (pitch_rate * cfg.sensitivity * cfg.vertical_ratio * sample.dt_s * y_sign)
            .clamp(-MAX_SAMPLE_DELTA_RAD, MAX_SAMPLE_DELTA_RAD);

        if !dh.is_finite() || !dp.is_finite() || (dh == 0.0 && dp == 0.0) {
            return None;
        }
        Some((dh, dp))
    }
}

/// Tear-free packed pair of signed micro-radian deltas `(dh_urad, dp_urad)` in one `AtomicU64`.
/// Provides 1e-6 radian precision with ±2,147 rad range and zero carry leak between axes.
pub struct AtomicGyroDelta(AtomicU64);

impl Default for AtomicGyroDelta {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicGyroDelta {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    #[inline]
    fn pack(dh: i32, dp: i32) -> u64 {
        u64::from(dh as u32) | (u64::from(dp as u32) << 32)
    }

    #[inline]
    fn unpack(bits: u64) -> (i32, i32) {
        (bits as u32 as i32, (bits >> 32) as u32 as i32)
    }

    pub fn add_rad(&self, dh_rad: f32, dp_rad: f32) {
        if !dh_rad.is_finite() || !dp_rad.is_finite() {
            return;
        }
        let dh = (f64::from(dh_rad) * URAD_PER_RAD).round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        let dp = (f64::from(dp_rad) * URAD_PER_RAD).round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        if dh == 0 && dp == 0 {
            return;
        }
        let mut cur = self.0.load(Ordering::Relaxed);
        loop {
            let (ch, cp) = Self::unpack(cur);
            let next = Self::pack(ch.saturating_add(dh), cp.saturating_add(dp));
            match self.0.compare_exchange_weak(cur, next, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => return,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn take_rad(&self) -> (f32, f32) {
        let (dh, dp) = Self::unpack(self.0.swap(0, Ordering::AcqRel));
        (
            (f64::from(dh) / URAD_PER_RAD) as f32,
            (f64::from(dp) / URAD_PER_RAD) as f32,
        )
    }

    pub fn clear(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_space_yaw_is_invariant_to_controller_pitch_tilt() {
        let world_turn_left_rate = 1.2f32;
        for tilt_deg in [0.0f32, 45.0, 90.0] {
            let t = tilt_deg.to_radians();
            // Gravity (up vector in controller frame) rotated by pitch angle t around X.
            let up = [0.0, t.cos(), -t.sin()];
            // Controller rotating around world-up at rate `world_turn_left_rate`.
            let gyro = [
                world_turn_left_rate * up[0],
                world_turn_left_rate * up[1],
                world_turn_left_rate * up[2],
            ];
            let (yaw, pitch) = project_rates(gyro, up, YawSpace::World);
            assert!(
                (yaw - world_turn_left_rate).abs() < 1e-5,
                "tilt={tilt_deg}: expected {world_turn_left_rate}, got {yaw}"
            );
            assert!(pitch.abs() < 1e-5);
        }
    }

    #[test]
    fn local_axis_modes_and_inversions_match_rage_signs() {
        let gyro = [0.5, 1.0, -0.25];
        let up = [0.0, 1.0, 0.0];
        assert_eq!(project_rates(gyro, up, YawSpace::Yaw), (1.0, 0.5));
        assert_eq!(project_rates(gyro, up, YawSpace::Roll), (-0.25, 0.5));
        assert_eq!(project_rates(gyro, up, YawSpace::Combined), (0.75, 0.5));

        let mut proc = GyroProcessor::new();
        let cfg = Config {
            sensitivity: 2.0,
            vertical_ratio: 0.5,
            yaw_space: YawSpace::Yaw,
            invert_x: true,
            invert_y: true,
            deadzone_rad_s: 0.0,
            smoothing_threshold_rad_s: 0.0,
            auto_calibrate_drift: false,
            ads_settle_ms: 0,
            ..Default::default()
        };
        let sample = ImuSample {
            gyro_rad_s: [1.0, 2.0, 0.0],
            accel_g: [0.0, 1.0, 0.0],
            dt_s: 0.01,
            l2_analog: 1.0,
            l1_held: false,
        };
        let (dh, dp) = proc.process_sample(&sample, &cfg, true, 1000).expect("delta");
        assert!((dh - (-0.04)).abs() < 1e-5);
        assert!((dp - (-0.01)).abs() < 1e-5);
    }

    #[test]
    fn deadzone_is_continuous_with_no_step_jump() {
        let dz = 0.05;
        assert_eq!(apply_deadzone(0.0, dz), 0.0);
        assert_eq!(apply_deadzone(0.05, dz), 0.0);
        assert_eq!(apply_deadzone(-0.05, dz), 0.0);
        assert!((apply_deadzone(0.051, dz) - 0.001).abs() < 1e-6);
        assert!((apply_deadzone(-0.051, dz) - (-0.001)).abs() < 1e-6);
    }

    #[test]
    fn soft_tiered_smoother_attenuates_jitter_and_passes_flicks_raw() {
        let mut s = SoftTieredSmoother::new();
        let thr = 0.20;
        // Small spike well below half threshold -> averaged over 4 frames (0.25x).
        let (y, p) = s.filter(0.04, -0.04, thr);
        assert!((y - 0.01).abs() < 1e-6);
        assert!((p - (-0.01)).abs() < 1e-6);
        // Fast flick above threshold -> exact raw passthrough.
        let (y_fast, p_fast) = s.filter(2.0, -1.5, thr);
        assert!((y_fast - 2.0).abs() < 1e-6);
        assert!((p_fast - (-1.5)).abs() < 1e-6);
    }

    #[test]
    fn drift_tracker_converges_when_stationary() {
        let mut drift = DriftTracker::new();
        let constant_bias = [0.012, -0.018, 0.006];
        let mut last = constant_bias;
        for _ in 0..800 {
            last = drift.apply(constant_bias, [0.0, 1.0, 0.0], 0.004, true, true);
        }
        assert!(last.iter().all(|v| v.abs() < 0.003), "residual bias too large: {last:?}");
    }

    #[test]
    fn drift_tracker_pauses_adaptation_while_aiming() {
        let mut drift = DriftTracker::new();
        let constant_bias = [0.012, -0.018, 0.006];
        for _ in 0..800 {
            drift.apply(constant_bias, [0.0, 1.0, 0.0], 0.004, true, true);
        }
        let learned = drift.bias();

        // Slow scoped pan (< DRIFT_STILL_GYRO_RAD_S) while aiming must NOT alter bias.
        let pan = [
            constant_bias[0],
            constant_bias[1] + 0.025,
            constant_bias[2],
        ];
        let mut out = pan;
        for _ in 0..500 {
            out = drift.apply(pan, [0.0, 1.0, 0.0], 0.004, true, false);
        }
        assert_eq!(drift.bias(), learned, "bias shifted while aiming");
        assert!(
            (out[1] - 0.025).abs() < 0.003,
            "slow pan was attenuated while aiming: {out:?}"
        );
    }

    #[test]
    fn aim_gate_flushes_and_enforces_settle_ms() {
        let mut proc = GyroProcessor::new();
        let cfg = Config {
            ads_settle_ms: 40,
            deadzone_rad_s: 0.0,
            smoothing_threshold_rad_s: 0.0,
            auto_calibrate_drift: false,
            ..Default::default()
        };
        let sample = ImuSample {
            gyro_rad_s: [0.0, 1.0, 0.0],
            accel_g: [0.0, 1.0, 0.0],
            dt_s: 0.004,
            l2_analog: 1.0,
            l1_held: false,
        };
        // Not aiming -> None.
        assert_eq!(proc.process_sample(&sample, &cfg, false, 0), None);
        // Rising edge at t=10ms -> blocked for 40ms.
        assert_eq!(proc.process_sample(&sample, &cfg, true, 10_000), None);
        assert_eq!(proc.process_sample(&sample, &cfg, true, 49_999), None);
        // At t=50ms -> emits.
        assert!(proc.process_sample(&sample, &cfg, true, 50_000).is_some());
        // Dropping aim and re-entering restarts settle window.
        assert_eq!(proc.process_sample(&sample, &cfg, false, 60_000), None);
        assert_eq!(proc.process_sample(&sample, &cfg, true, 70_000), None);
    }

    #[test]
    fn atomic_gyro_delta_accumulates_negative_values_without_carry_leak() {
        let delta = AtomicGyroDelta::new();
        delta.add_rad(-0.001_500, 0.002_250);
        delta.add_rad(-0.000_500, -0.004_000);
        delta.add_rad(0.010_000, 0.000_750);
        let (h, p) = delta.take_rad();
        assert!((h - 0.008).abs() < 1e-5, "h={h}");
        assert!((p - (-0.001)).abs() < 1e-5, "p={p}");
        assert_eq!(delta.take_rad(), (0.0, 0.0));
        delta.add_rad(0.5, -0.5);
        delta.clear();
        assert_eq!(delta.take_rad(), (0.0, 0.0));
    }
}
