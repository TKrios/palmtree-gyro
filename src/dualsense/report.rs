//! Pure DualSense HID report parser, CRC-32 verifier, calibration parser, and MAC helpers.

use super::{AxisCalibration, DS_ACC_RES_PER_G, DS_GYRO_RES_PER_DEG_S, DS_NOMINAL_GYRO_SENS, ImuCalibration, RawImu};

pub const REPORT_ID_USB_INPUT: u8 = 0x01;
pub const REPORT_ID_BT_FULL_INPUT: u8 = 0x31;
pub const FEATURE_ID_CALIBRATION: u8 = 0x05;
pub const FEATURE_ID_PAIRING: u8 = 0x09;

pub const USB_REPORT_MIN_LEN: usize = 64;
pub const BT_FULL_REPORT_MIN_LEN: usize = 78;
pub const CALIBRATION_MIN_LEN: usize = 35;

/// Seed byte prepended to DualSense Bluetooth input reports for CRC-32 validation.
const BT_INPUT_CRC_SEED: u8 = 0xA1;
/// DualSense IMU hardware timestamp frequency (3 MHz = 1/3 microsecond ticks).
const SENSOR_TIMESTAMP_HZ: f64 = 3_000_000.0;
const MIN_DT_S: f32 = 0.0002;
const MAX_DT_S: f32 = 0.05;

/// Outcome of parsing a single HID input report buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParseOutcome {
    Sample(RawImu),
    /// Bluetooth controller is still sending minimal 0x01 reports; request Feature Report 0x05.
    ShortBluetoothReport,
    /// Bluetooth CRC-32 check failed (corrupt wireless frame).
    BadCrc,
    /// Report ID or length is unrelated / too short.
    Ignored,
}

/// Computes IEEE CRC-32 over `parts` concatenated in order.
pub fn crc32_ieee(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for part in parts {
        for &byte in *part {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
    }
    !crc
}

#[inline]
fn le_i16(buf: &[u8], offset: usize) -> i16 {
    i16::from_le_bytes([buf[offset], buf[offset + 1]])
}

#[inline]
fn le_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]])
}

/// Parses a DualSense USB (`0x01`, 64+ B) or Bluetooth (`0x31`, 78+ B) HID input report.
pub fn parse_input_report(report: &[u8], bluetooth: bool) -> ParseOutcome {
    let Some(&report_id) = report.first() else {
        return ParseOutcome::Ignored;
    };

    let common = match (bluetooth, report_id) {
        (false, REPORT_ID_USB_INPUT) => {
            if report.len() < USB_REPORT_MIN_LEN {
                return ParseOutcome::Ignored;
            }
            1usize
        }
        (true, REPORT_ID_USB_INPUT) => return ParseOutcome::ShortBluetoothReport,
        (true, REPORT_ID_BT_FULL_INPUT) => {
            if report.len() < BT_FULL_REPORT_MIN_LEN {
                return ParseOutcome::Ignored;
            }
            let expected = le_u32(report, 74);
            let actual = crc32_ieee(&[&[BT_INPUT_CRC_SEED], &report[..74]]);
            if actual != expected {
                return ParseOutcome::BadCrc;
            }
            2usize
        }
        _ => return ParseOutcome::Ignored,
    };

    let l2_analog = f32::from(report[common + 4]) / 255.0;
    let buttons1 = report[common + 8];
    let buttons2 = report[common + 9];
    let l1_held = (buttons1 & 0x01) != 0;
    let mute_held = (buttons2 & 0x04) != 0;

    let gyro = [
        le_i16(report, common + 15),
        le_i16(report, common + 17),
        le_i16(report, common + 19),
    ];
    let accel = [
        le_i16(report, common + 21),
        le_i16(report, common + 23),
        le_i16(report, common + 25),
    ];
    let sensor_timestamp = le_u32(report, common + 27);

    ParseOutcome::Sample(RawImu {
        gyro,
        accel,
        sensor_timestamp,
        l2_analog,
        l1_held,
        mute_held,
    })
}

/// Parses DualSense Feature Report `0x05` IMU factory calibration data.
/// Uses SDL3's sanity checks; returns `None` if the buffer is invalid so callers fall back
/// to [`ImuCalibration::nominal`].
pub fn parse_calibration_0x05(buf: &[u8]) -> Option<ImuCalibration> {
    if buf.len() < CALIBRATION_MIN_LEN || buf[0] != FEATURE_ID_CALIBRATION {
        return None;
    }

    let gyro_pitch_bias = le_i16(buf, 1);
    let gyro_yaw_bias = le_i16(buf, 3);
    let gyro_roll_bias = le_i16(buf, 5);

    let gyro_pitch_plus = le_i16(buf, 7);
    let gyro_pitch_minus = le_i16(buf, 9);
    let gyro_yaw_plus = le_i16(buf, 11);
    let gyro_yaw_minus = le_i16(buf, 13);
    let gyro_roll_plus = le_i16(buf, 15);
    let gyro_roll_minus = le_i16(buf, 17);

    let gyro_speed_plus = le_i16(buf, 19);
    let gyro_speed_minus = le_i16(buf, 21);

    let acc_x_plus = le_i16(buf, 23);
    let acc_x_minus = le_i16(buf, 25);
    let acc_y_plus = le_i16(buf, 27);
    let acc_y_minus = le_i16(buf, 29);
    let acc_z_plus = le_i16(buf, 31);
    let acc_z_minus = le_i16(buf, 33);

    let speed_2x = f32::from(gyro_speed_plus) + f32::from(gyro_speed_minus);
    let numer = speed_2x * DS_GYRO_RES_PER_DEG_S;

    let gyro_params = [
        (gyro_pitch_bias, gyro_pitch_plus, gyro_pitch_minus),
        (gyro_yaw_bias, gyro_yaw_plus, gyro_yaw_minus),
        (gyro_roll_bias, gyro_roll_plus, gyro_roll_minus),
    ];
    let mut gyro = [AxisCalibration {
        bias: 0,
        sensitivity: DS_NOMINAL_GYRO_SENS,
    }; 3];
    for (i, &(bias, plus, minus)) in gyro_params.iter().enumerate() {
        let denom = f32::from(plus) - f32::from(minus);
        if denom == 0.0 || !denom.is_finite() {
            return None;
        }
        let sensitivity = numer / denom;
        if !sensitivity.is_finite()
            || bias.saturating_abs() > 1024
            || (1.0 - sensitivity / DS_NOMINAL_GYRO_SENS).abs() > 0.5
        {
            return None;
        }
        gyro[i] = AxisCalibration { bias, sensitivity };
    }

    let acc_params = [
        (acc_x_plus, acc_x_minus),
        (acc_y_plus, acc_y_minus),
        (acc_z_plus, acc_z_minus),
    ];
    let mut accel = [AxisCalibration {
        bias: 0,
        sensitivity: 1.0,
    }; 3];
    for (i, &(plus, minus)) in acc_params.iter().enumerate() {
        let range_2g = i32::from(plus) - i32::from(minus);
        if range_2g == 0 {
            return None;
        }
        let bias = i32::from(plus) - range_2g / 2;
        if bias.abs() > 1024 {
            return None;
        }
        let sensitivity = 2.0 * DS_ACC_RES_PER_G / range_2g as f32;
        if !sensitivity.is_finite() || (1.0 - sensitivity).abs() > 0.5 {
            return None;
        }
        accel[i] = AxisCalibration {
            bias: bias as i16,
            sensitivity,
        };
    }

    Some(ImuCalibration {
        gyro,
        accel,
        hardware_calibrated: true,
    })
}

/// Computes jitter-free sample intervals from the DualSense's 3 MHz wrapping sensor timestamp.
#[derive(Clone, Copy, Debug, Default)]
pub struct TimestampTracker {
    prev_hw_ts: Option<u32>,
}

impl TimestampTracker {
    pub const fn new() -> Self {
        Self { prev_hw_ts: None }
    }

    /// Returns delta time in seconds, falling back to `fallback_dt_s` on the first sample
    /// or when the hardware delta falls outside `[0.0002, 0.05]` s.
    pub fn step(&mut self, hw_ts: u32, fallback_dt_s: f32) -> f32 {
        let fallback = fallback_dt_s.clamp(MIN_DT_S, MAX_DT_S);
        let Some(prev) = self.prev_hw_ts.replace(hw_ts) else {
            return fallback;
        };
        let delta_ticks = hw_ts.wrapping_sub(prev);
        let dt_s = (f64::from(delta_ticks) / SENSOR_TIMESTAMP_HZ) as f32;
        if dt_s.is_finite() && (MIN_DT_S..=MAX_DT_S).contains(&dt_s) {
            dt_s
        } else {
            fallback
        }
    }
}

/// Extracts the 6-byte Bluetooth MAC address from Feature Report `0x09` (bytes `1..7`).
pub fn parse_pairing_mac(feature_0x09: &[u8]) -> Option<[u8; 6]> {
    if feature_0x09.first() != Some(&FEATURE_ID_PAIRING) {
        return None;
    }
    let mac: [u8; 6] = feature_0x09.get(1..7)?.try_into().ok()?;
    (mac != [0u8; 6]).then_some(mac)
}

/// Parses a Windows Bluetooth HID serial string (12 hex digits, optional `:`/`-`) into
/// pairing-report byte order (reversed).
pub fn parse_serial_mac(serial: &str) -> Option<[u8; 6]> {
    let digits: Vec<u8> = serial
        .bytes()
        .filter(|b| !matches!(b, b':' | b'-'))
        .map(|b| char::from(b).to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    if digits.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    let (pairs, _) = digits.as_chunks::<2>();
    for (byte, pair) in mac.iter_mut().rev().zip(pairs) {
        *byte = (pair[0] << 4) | pair[1];
    }
    (mac != [0u8; 6]).then_some(mac)
}

/// Detects whether a Windows HID device path refers to a Bluetooth transport.
pub fn is_bluetooth_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("{00001124-") || lower.contains("vid&0002")
}

/// Sorts HID paths so USB interfaces are always opened before Bluetooth twins.
pub fn sort_paths_usb_first<T, F>(paths: &mut [T], path_str: F)
where
    F: Fn(&T) -> String,
{
    paths.sort_by_key(|p| is_bluetooth_path(&path_str(p)));
}

/// Returns `true` when `now_ms` is outside the debounce cooldown after `last_ms` (`0` = never triggered).
#[inline]
pub fn debounce_elapsed(last_ms: u64, now_ms: u64, cooldown_ms: u64) -> bool {
    last_ms == 0 || now_ms.saturating_sub(last_ms) >= cooldown_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_usb_report(
        gyro: [i16; 3],
        accel: [i16; 3],
        ts: u32,
        l2: u8,
        buttons1: u8,
        buttons2: u8,
    ) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[5] = l2;
        r[9] = buttons1;
        r[10] = buttons2;
        for (i, &g) in gyro.iter().enumerate() {
            r[16 + i * 2..18 + i * 2].copy_from_slice(&g.to_le_bytes());
        }
        for (i, &a) in accel.iter().enumerate() {
            r[22 + i * 2..24 + i * 2].copy_from_slice(&a.to_le_bytes());
        }
        r[28..32].copy_from_slice(&ts.to_le_bytes());
        r
    }

    fn make_bt_report(
        gyro: [i16; 3],
        accel: [i16; 3],
        ts: u32,
        l2: u8,
        buttons1: u8,
        buttons2: u8,
    ) -> Vec<u8> {
        let mut r = vec![0u8; 78];
        r[0] = 0x31;
        r[1] = 0x02;
        r[6] = l2;
        r[10] = buttons1;
        r[11] = buttons2;
        for (i, &g) in gyro.iter().enumerate() {
            r[17 + i * 2..19 + i * 2].copy_from_slice(&g.to_le_bytes());
        }
        for (i, &a) in accel.iter().enumerate() {
            r[23 + i * 2..25 + i * 2].copy_from_slice(&a.to_le_bytes());
        }
        r[29..33].copy_from_slice(&ts.to_le_bytes());
        let crc = crc32_ieee(&[&[0xA1], &r[..74]]);
        r[74..78].copy_from_slice(&crc.to_le_bytes());
        r
    }

    #[test]
    fn parses_usb_0x01_input_report() {
        let r = make_usb_report([100, -200, 300], [0, 8192, -50], 123_456, 255, 0x01, 0x04);
        assert_eq!(
            parse_input_report(&r, false),
            ParseOutcome::Sample(RawImu {
                gyro: [100, -200, 300],
                accel: [0, 8192, -50],
                sensor_timestamp: 123_456,
                l2_analog: 1.0,
                l1_held: true,
                mute_held: true,
            })
        );
    }

    #[test]
    fn parses_bt_0x31_and_rejects_corrupted_crc() {
        let mut r = make_bt_report([-50, 400, 12], [10, 8100, 20], 999_999, 128, 0x00, 0x04);
        let parsed = parse_input_report(&r, true);
        match parsed {
            ParseOutcome::Sample(s) => {
                assert_eq!(s.gyro, [-50, 400, 12]);
                assert_eq!(s.accel, [10, 8100, 20]);
                assert_eq!(s.sensor_timestamp, 999_999);
                assert!((s.l2_analog - 128.0 / 255.0).abs() < 1e-4);
                assert!(!s.l1_held);
                assert!(s.mute_held);
            }
            other => panic!("expected Sample, got {other:?}"),
        }
        // Single-bit flip must fail CRC-32 check.
        r[20] ^= 0x01;
        assert_eq!(parse_input_report(&r, true), ParseOutcome::BadCrc);
    }

    #[test]
    fn detects_short_bluetooth_0x01_report() {
        let r = vec![0x01u8; 64];
        assert_eq!(parse_input_report(&r, true), ParseOutcome::ShortBluetoothReport);
    }

    #[test]
    fn parses_valid_calibration_0x05_and_rejects_bad_data() {
        let mut buf = vec![0u8; 41];
        buf[0] = 0x05;
        let vals: [i16; 17] = [
            10, -5, 2,          // gyro pitch, yaw, roll bias
            9000, -9000,        // pitch plus/minus
            9000, -9000,        // yaw plus/minus
            9000, -9000,        // roll plus/minus
            540, 540,           // speed plus/minus (deg/s) -> 1080 * 1024 / 18000 = 61.44
            8200, -8184,        // accel x plus/minus -> range 16384, bias 8, sens 1.0
            8192, -8192,        // accel y
            8192, -8192,        // accel z
        ];
        for (i, v) in vals.iter().enumerate() {
            buf[1 + i * 2..3 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        let cal = parse_calibration_0x05(&buf).expect("valid calibration");
        assert!(cal.hardware_calibrated);
        assert_eq!(cal.gyro[0].bias, 10);
        assert!((cal.gyro[0].sensitivity - 61.44).abs() < 1e-2);
        assert_eq!(cal.accel[0].bias, 8);
        assert!((cal.accel[0].sensitivity - 1.0).abs() < 1e-4);

        let g_rad = cal.gyro_to_rad_s([10, -5, 2]);
        assert!(g_rad.iter().all(|v| v.abs() < 1e-6));

        let a_g = cal.accel_to_g([8, 8192, 0]);
        assert!(a_g[0].abs() < 1e-4);
        assert!((a_g[1] - 1.0).abs() < 1e-4);
        assert!(a_g[2].abs() < 1e-4);

        // Corrupt gyro denominator -> rejected.
        let mut bad = buf.clone();
        bad[7..9].copy_from_slice(&0i16.to_le_bytes());
        bad[9..11].copy_from_slice(&0i16.to_le_bytes());
        assert_eq!(parse_calibration_0x05(&bad), None);

        // Out-of-bounds bias -> rejected.
        let mut bad_bias = buf;
        bad_bias[1..3].copy_from_slice(&2000i16.to_le_bytes());
        assert_eq!(parse_calibration_0x05(&bad_bias), None);
    }

    #[test]
    fn timestamp_tracker_handles_3mhz_wrap_and_fallback() {
        let mut t = TimestampTracker::new();
        assert!((t.step(1000, 0.004) - 0.004).abs() < 1e-6);
        assert!((t.step(13_000, 0.010) - 0.004).abs() < 1e-6); // 12000 ticks @ 3 MHz = 4 ms
        // Wrap around u32::MAX.
        let mut w = TimestampTracker::new();
        w.step(u32::MAX - 5_999, 0.004);
        assert!((w.step(6_000, 0.010) - 0.004).abs() < 1e-5);
        // Huge gap -> fallback.
        assert!((w.step(900_000_000, 0.008) - 0.008).abs() < 1e-6);
    }

    #[test]
    fn mac_extraction_and_usb_first_sort() {
        let mut feat = [0u8; 20];
        feat[0] = 0x09;
        feat[1..7].copy_from_slice(&[0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!(parse_pairing_mac(&feat), Some([0x66, 0x55, 0x44, 0x33, 0x22, 0x11]));
        assert_eq!(parse_serial_mac("11:22:33:44:55:66"), Some([0x66, 0x55, 0x44, 0x33, 0x22, 0x11]));
        assert_eq!(parse_serial_mac("00-00-00-00-00-00"), None);

        let mut paths = vec![
            r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6".to_string(),
            r"\\?\hid#vid_054c&pid_0ce6&mi_03".to_string(),
        ];
        sort_paths_usb_first(&mut paths, |s| s.clone());
        assert!(!is_bluetooth_path(&paths[0]));
        assert!(is_bluetooth_path(&paths[1]));
    }

    #[test]
    fn mute_debounce_cooldown_blocks_rapid_retriggers() {
        assert!(debounce_elapsed(0, 1, 250));
        assert!(!debounce_elapsed(1_000, 1_000, 250));
        assert!(!debounce_elapsed(1_000, 1_249, 250));
        assert!(debounce_elapsed(1_000, 1_250, 250));
        assert!(debounce_elapsed(1_000, 1_500, 250));
    }
}
