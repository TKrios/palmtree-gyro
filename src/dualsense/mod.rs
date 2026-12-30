//! DualSense & DualSense Edge identification, calibration types, and HID reader.

pub mod report;
#[cfg(windows)]
pub mod win_hid;

use std::f32::consts::PI;

/// Sony Interactive Entertainment USB/BT Vendor ID.
pub const SONY_VID: u16 = 0x054C;
/// DualSense Wireless Controller Product ID.
pub const DUALSENSE_PID: u16 = 0x0CE6;
/// DualSense Edge Wireless Controller Product ID.
pub const DUALSENSE_EDGE_PID: u16 = 0x0DF2;

/// DualSense resolution constants from Linux `hid-playstation.c` / SDL3 `SDL_hidapi_ps5.c`.
pub const DS_GYRO_RES_PER_DEG_S: f32 = 1024.0;
pub const DS_ACC_RES_PER_G: f32 = 8192.0;
pub const DS_NOMINAL_GYRO_SENS: f32 = 64.0;

/// Supported DualSense models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DualSenseModel {
    Standard,
    Edge,
}

impl DualSenseModel {
    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "DualSense",
            Self::Edge => "DualSense Edge",
        }
    }

    /// Identifies a supported DualSense model from VID/PID (excludes DS4 and other pads).
    pub fn from_vid_pid(vendor: u16, product: u16) -> Option<Self> {
        match (vendor, product) {
            (SONY_VID, DUALSENSE_PID) => Some(Self::Standard),
            (SONY_VID, DUALSENSE_EDGE_PID) => Some(Self::Edge),
            _ => None,
        }
    }

    /// Parses VID/PID from a Windows HID device interface path.
    /// Supports both USB (`vid_054c&pid_0ce6`) and Bluetooth (`vid&0002054c_pid&0ce6`).
    pub fn from_hid_path(path: &str) -> Option<Self> {
        let lower = path.to_ascii_lowercase();
        let hex4 = |prefix: &str| -> Option<u16> {
            let start = lower.find(prefix)? + prefix.len();
            u16::from_str_radix(lower.get(start..start + 4)?, 16).ok()
        };
        let vendor = hex4("vid_").or_else(|| hex4("vid&0002"))?;
        let product = hex4("pid_").or_else(|| hex4("pid&"))?;
        Self::from_vid_pid(vendor, product)
    }
}

/// Per-axis calibration parameters matching SDL3 `SDL_hidapi_ps5.c`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisCalibration {
    pub bias: i16,
    pub sensitivity: f32,
}

/// Factory IMU calibration for gyro (pitch, yaw, roll) and accelerometer (x, y, z).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImuCalibration {
    pub gyro: [AxisCalibration; 3],
    pub accel: [AxisCalibration; 3],
    pub hardware_calibrated: bool,
}

impl Default for ImuCalibration {
    fn default() -> Self {
        Self::nominal()
    }
}

impl ImuCalibration {
    /// Nominal uncalibrated DualSense scaling (fallback when Feature Report `0x05` is unavailable or invalid).
    pub fn nominal() -> Self {
        Self {
            gyro: [AxisCalibration {
                bias: 0,
                sensitivity: DS_NOMINAL_GYRO_SENS,
            }; 3],
            accel: [AxisCalibration {
                bias: 0,
                sensitivity: 1.0,
            }; 3],
            hardware_calibrated: false,
        }
    }

    /// Converts raw `i16` gyro samples `[pitch, yaw, roll]` to rad/s.
    pub fn gyro_to_rad_s(&self, raw: [i16; 3]) -> [f32; 3] {
        let mut out = [0.0f32; 3];
        for i in 0..3 {
            let cal = self.gyro[i];
            let deg_s = (f32::from(raw[i]) - f32::from(cal.bias)) * cal.sensitivity / DS_GYRO_RES_PER_DEG_S;
            out[i] = deg_s * (PI / 180.0);
        }
        out
    }

    /// Converts raw `i16` accelerometer samples `[x, y, z]` to g.
    pub fn accel_to_g(&self, raw: [i16; 3]) -> [f32; 3] {
        let mut out = [0.0f32; 3];
        for i in 0..3 {
            let cal = self.accel[i];
            out[i] = (f32::from(raw[i]) - f32::from(cal.bias)) * cal.sensitivity / DS_ACC_RES_PER_G;
        }
        out
    }
}

/// Uncalibrated IMU sample extracted from a USB `0x01` or Bluetooth `0x31` report.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawImu {
    pub gyro: [i16; 3],
    pub accel: [i16; 3],
    pub sensor_timestamp: u32,
    pub l2_analog: f32,
    pub l1_held: bool,
    pub mute_held: bool,
}

/// Calibrated IMU sample ready for gyro DSP processing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImuSample {
    pub gyro_rad_s: [f32; 3],
    pub accel_g: [f32; 3],
    pub dt_s: f32,
    pub l2_analog: f32,
    pub l1_held: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_dualsense_and_edge_usb_and_bt_paths() {
        assert_eq!(
            DualSenseModel::from_hid_path(r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1234&0&0000#{4d1e55b2}"),
            Some(DualSenseModel::Standard)
        );
        assert_eq!(
            DualSenseModel::from_hid_path(r"\\?\hid#vid_054c&pid_0df2&mi_03#8&1234&0&0000#{4d1e55b2}"),
            Some(DualSenseModel::Edge)
        );
        assert_eq!(
            DualSenseModel::from_hid_path(r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#9&abcd"),
            Some(DualSenseModel::Standard)
        );
        assert_eq!(
            DualSenseModel::from_hid_path(r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0df2#9&abcd"),
            Some(DualSenseModel::Edge)
        );
    }

    #[test]
    fn rejects_ds4_and_non_sony_devices() {
        assert_eq!(DualSenseModel::from_vid_pid(SONY_VID, 0x05C4), None); // DS4 v1
        assert_eq!(DualSenseModel::from_vid_pid(SONY_VID, 0x09CC), None); // DS4 v2
        assert_eq!(DualSenseModel::from_vid_pid(SONY_VID, 0x0BA0), None); // DS4 dongle
        assert_eq!(DualSenseModel::from_vid_pid(0x045E, 0x02FF), None); // Xbox
        assert_eq!(
            DualSenseModel::from_hid_path(r"\\?\hid#vid_054c&pid_09cc&mi_03#8&1234"),
            None
        );
    }
}
