//! Shared read-only Windows HID reader for DualSense and DualSense Edge controllers.
//! Opens handles with `GENERIC_READ` and `FILE_SHARE_READ | FILE_SHARE_WRITE` so Tequila's
//! adaptive triggers, haptics, rumble, lightbar, and speaker remain undisturbed.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetAttributes,
    HidD_GetFeature, HidD_GetHidGuid, HidD_GetPreparsedData, HidD_GetSerialNumberString,
    HidP_GetCaps,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResultEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::CreateEventW;

use super::report::{
    FEATURE_ID_CALIBRATION, FEATURE_ID_PAIRING, ParseOutcome, TimestampTracker, debounce_elapsed,
    is_bluetooth_path, parse_calibration_0x05, parse_input_report, parse_pairing_mac,
    parse_serial_mac, sort_paths_usb_first,
};
use super::{DualSenseModel, ImuCalibration, ImuSample};
use crate::config::{ControllerToggle, LIVE_CONFIG, watcher::ConfigWatcher};
use crate::gyro::{ATOMIC_DELTA, GyroProcessor};
use crate::log;

const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const READ_TIMEOUT_MS: u32 = 500;
const MUTE_DEBOUNCE_MS: u64 = 250;

/// Latest analog L2 trigger reading (0.0..=1.0) from HID fallback when game actions can't resolve.
static HID_L2_BITS: AtomicU32 = AtomicU32::new(0);
/// Number of currently active DualSense reader sessions.
static CONNECTED_COUNT: AtomicU32 = AtomicU32::new(0);
/// Set by the game-thread camera hook when on-foot weapon aiming is eligible.
static AIMING_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Edge-triggered DualSense controller toggle request (e.g. Mic Mute button).
static PAD_TOGGLE_PENDING: AtomicBool = AtomicBool::new(false);
/// Process-wide timestamp (monotonic ms, `0` = never) of the last queued Mute toggle.
static LAST_MUTE_TOGGLE_MS: AtomicU64 = AtomicU64::new(0);
/// Shutdown signal for scanner and reader threads.
static STOPPING: AtomicBool = AtomicBool::new(false);
static NEXT_PAD_ID: AtomicU64 = AtomicU64::new(1);

struct OpenPad {
    id: u64,
    handle: usize,
    path: Vec<u16>,
    mac: Option<[u8; 6]>,
}

static OPEN_PADS: Mutex<Vec<OpenPad>> = Mutex::new(Vec::new());
static SCAN_WAKE: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());
static SCAN_THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static READER_THREADS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

pub fn set_aiming_active(active: bool) {
    AIMING_ACTIVE.store(active, Ordering::Release);
}

pub fn take_pad_toggle_pressed() -> bool {
    PAD_TOGGLE_PENDING.swap(false, Ordering::AcqRel)
}

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn try_queue_mute_toggle() -> bool {
    let now_ms = monotonic_ms();
    let mut last = LAST_MUTE_TOGGLE_MS.load(Ordering::Acquire);
    loop {
        if !debounce_elapsed(last, now_ms, MUTE_DEBOUNCE_MS) {
            return false;
        }
        match LAST_MUTE_TOGGLE_MS.compare_exchange_weak(
            last,
            now_ms,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(current) => last = current,
        }
    }
}

pub fn hid_l2_analog() -> f32 {
    if CONNECTED_COUNT.load(Ordering::Relaxed) == 0 {
        0.0
    } else {
        f32::from_bits(HID_L2_BITS.load(Ordering::Relaxed))
    }
}

#[allow(dead_code)]
pub fn connected_count() -> u32 {
    CONNECTED_COUNT.load(Ordering::Relaxed)
}

fn wake_scan() {
    let mut seq = SCAN_WAKE.0.lock().unwrap_or_else(PoisonError::into_inner);
    *seq = seq.wrapping_add(1);
    SCAN_WAKE.1.notify_all();
}

fn wait_for_scan(timeout: Duration) {
    let guard = SCAN_WAKE.0.lock().unwrap_or_else(PoisonError::into_inner);
    let since = *guard;
    let _ = SCAN_WAKE
        .1
        .wait_timeout_while(guard, timeout, |seq| *seq == since && !STOPPING.load(Ordering::Acquire));
}

/// Starts the background HID scanner thread (which also polls `ConfigWatcher` at ~1 Hz).
pub fn start(mut watcher: ConfigWatcher) {
    STOPPING.store(false, Ordering::Release);
    let handle = thread::Builder::new()
        .name("palmtree-hid-scan".into())
        .spawn(move || {
            log::info("hid: DualSense scanner thread started (read-only shared mode)");
            let mut last_scan = Instant::now() - SCAN_INTERVAL;
            while !STOPPING.load(Ordering::Acquire) {
                watcher.poll();
                if last_scan.elapsed() >= SCAN_INTERVAL {
                    last_scan = Instant::now();
                    scan_once();
                }
                wait_for_scan(Duration::from_millis(1000));
            }
            log::info("hid: scanner thread stopped");
        });
    match handle {
        Ok(h) => {
            *SCAN_THREAD.lock().unwrap_or_else(PoisonError::into_inner) = Some(h);
        }
        Err(e) => log::error(&format!("hid: failed to spawn scanner thread: {e}")),
    }
}

/// Signals shutdown, cancels overlapped HID reads, and waits briefly for reader/scanner threads.
pub fn stop() {
    STOPPING.store(true, Ordering::Release);
    AIMING_ACTIVE.store(false, Ordering::Release);
    PAD_TOGGLE_PENDING.store(false, Ordering::Relaxed);
    LAST_MUTE_TOGGLE_MS.store(0, Ordering::Relaxed);
    wake_scan();

    // Cancel all in-flight overlapped reads immediately.
    {
        let pads = OPEN_PADS.lock().unwrap_or_else(PoisonError::into_inner);
        for pad in pads.iter() {
            unsafe {
                CancelIoEx(pad.handle as HANDLE, std::ptr::null());
            }
        }
    }

    let deadline = Instant::now() + Duration::from_millis(250);
    if let Some(h) = SCAN_THREAD.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = join_bounded(h, deadline);
    }
    let readers: Vec<JoinHandle<()>> = {
        let mut guard = READER_THREADS.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *guard)
    };
    for h in readers {
        let _ = join_bounded(h, deadline);
    }
    HID_L2_BITS.store(0, Ordering::Relaxed);
}

fn join_bounded(handle: JoinHandle<()>, deadline: Instant) -> bool {
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = handle.join();
    true
}

fn enumerate_hid_paths() -> Vec<Vec<u16>> {
    let mut paths = Vec::new();
    unsafe {
        let mut guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(
            &guid,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == INVALID_HANDLE_VALUE as isize {
            return paths;
        }
        let mut index = 0u32;
        loop {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..std::mem::zeroed()
            };
            if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, index, &mut iface) == 0 {
                break;
            }
            index += 1;

            let mut required = 0u32;
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &iface,
                std::ptr::null_mut(),
                0,
                &mut required,
                std::ptr::null_mut(),
            );
            let min_hdr = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            if (required as usize) <= min_hdr {
                continue;
            }
            let words = (required as usize).div_ceil(2);
            let mut buf = vec![0u16; words];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &iface,
                detail,
                required,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let path_ptr = (*detail).DevicePath.as_ptr();
            let mut len = 0usize;
            while len < (required as usize - 4) / 2 && *path_ptr.add(len) != 0 {
                len += 1;
            }
            if len > 0 {
                paths.push(std::slice::from_raw_parts(path_ptr, len).to_vec());
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    paths
}

struct ReportCaps {
    input_len: usize,
    feature_len: usize,
}

fn query_caps(handle: HANDLE) -> Option<ReportCaps> {
    unsafe {
        let mut preparsed = 0isize;
        if HidD_GetPreparsedData(handle, &mut preparsed) == 0 || preparsed == 0 {
            return None;
        }
        let mut caps: HIDP_CAPS = std::mem::zeroed();
        let ok = HidP_GetCaps(preparsed, &mut caps) == HIDP_STATUS_SUCCESS;
        HidD_FreePreparsedData(preparsed);
        if !ok || caps.InputReportByteLength == 0 {
            return None;
        }
        Some(ReportCaps {
            input_len: usize::from(caps.InputReportByteLength),
            feature_len: usize::from(caps.FeatureReportByteLength),
        })
    }
}

fn get_feature(handle: HANDLE, report_id: u8, buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return false;
    }
    buf.fill(0);
    buf[0] = report_id;
    unsafe { HidD_GetFeature(handle, buf.as_mut_ptr().cast::<c_void>(), buf.len() as u32) != 0 }
}

fn read_mac(handle: HANDLE, bluetooth: bool, feature_buf: &mut [u8]) -> Option<[u8; 6]> {
    if get_feature(handle, FEATURE_ID_PAIRING, feature_buf) {
        if let Some(mac) = parse_pairing_mac(feature_buf) {
            return Some(mac);
        }
    }
    if bluetooth {
        let mut serial = [0u16; 64];
        let ok = unsafe {
            HidD_GetSerialNumberString(
                handle,
                serial.as_mut_ptr().cast::<c_void>(),
                (serial.len() * 2) as u32,
            ) != 0
        };
        if ok {
            let end = serial.iter().position(|&c| c == 0).unwrap_or(serial.len());
            let s = String::from_utf16_lossy(&serial[..end]);
            return parse_serial_mac(&s);
        }
    }
    None
}

fn open_read_only(path: &[u16]) -> Option<(HANDLE, DualSenseModel, ReportCaps)> {
    let mut wide = path.to_vec();
    wide.push(0);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut attrs = HIDD_ATTRIBUTES {
        Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
        VendorID: 0,
        ProductID: 0,
        VersionNumber: 0,
    };
    let model = unsafe {
        if HidD_GetAttributes(handle, &mut attrs) != 0 {
            DualSenseModel::from_vid_pid(attrs.VendorID, attrs.ProductID)
        } else {
            None
        }
    };
    let Some(model) = model else {
        unsafe { CloseHandle(handle) };
        return None;
    };
    let Some(caps) = query_caps(handle) else {
        unsafe { CloseHandle(handle) };
        return None;
    };
    Some((handle, model, caps))
}

/// One-shot shared RW feature report query used only when a Bluetooth controller remains in
/// short `0x01` mode after our read-only `HidD_GetFeature(0x05)`. Immediately closes the handle.
fn wake_bt_feature_0x05(path: &[u16], feature_len: usize) -> Option<ImuCalibration> {
    if feature_len < 35 {
        return None;
    }
    let mut wide = path.to_vec();
    wide.push(0);
    let temp = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            std::ptr::null_mut(),
        )
    };
    if temp == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut buf = vec![0u8; feature_len];
    let cal = if get_feature(temp, FEATURE_ID_CALIBRATION, &mut buf) {
        parse_calibration_0x05(&buf)
    } else {
        None
    };
    unsafe { CloseHandle(temp) };
    cal
}

fn scan_once() {
    let mut paths = enumerate_hid_paths();
    sort_paths_usb_first(&mut paths, |p| String::from_utf16_lossy(p));

    // Reap finished reader threads.
    {
        let mut threads = READER_THREADS.lock().unwrap_or_else(PoisonError::into_inner);
        threads.retain(|h| !h.is_finished());
    }

    for path in paths {
        if STOPPING.load(Ordering::Acquire) {
            break;
        }
        let path_str = String::from_utf16_lossy(&path);
        if DualSenseModel::from_hid_path(&path_str).is_none() {
            continue;
        }
        let bluetooth = is_bluetooth_path(&path_str);

        {
            let pads = OPEN_PADS.lock().unwrap_or_else(PoisonError::into_inner);
            if pads.iter().any(|p| p.path == path) {
                continue;
            }
        }

        let Some((handle, model, caps)) = open_read_only(&path) else {
            continue;
        };

        let mut feature_buf = vec![0u8; caps.feature_len.max(64)];
        let mac = read_mac(handle, bluetooth, &mut feature_buf);

        // Deduplicate USB + Bluetooth twins of the same physical controller.
        if let Some(m) = mac {
            let duplicate = {
                let pads = OPEN_PADS.lock().unwrap_or_else(PoisonError::into_inner);
                pads.iter().any(|p| p.mac == Some(m))
            };
            if duplicate {
                unsafe { CloseHandle(handle) };
                log::debug(&format!(
                    "hid: skipping duplicate {} {} interface (same MAC already open)",
                    model.name(),
                    if bluetooth { "Bluetooth" } else { "USB" }
                ));
                continue;
            }
        }

        // Request Feature Report 0x05 (fetches factory IMU calibration & promotes BT to 0x31).
        let calibration = if get_feature(handle, FEATURE_ID_CALIBRATION, &mut feature_buf) {
            parse_calibration_0x05(&feature_buf).unwrap_or_else(|| {
                log::warn(&format!("hid: {} calibration report invalid; using nominal scaling", model.name()));
                ImuCalibration::nominal()
            })
        } else {
            log::warn(&format!("hid: {} Feature Report 0x05 unavailable; using nominal scaling", model.name()));
            ImuCalibration::nominal()
        };

        let id = NEXT_PAD_ID.fetch_add(1, Ordering::Relaxed);
        {
            let mut pads = OPEN_PADS.lock().unwrap_or_else(PoisonError::into_inner);
            pads.push(OpenPad {
                id,
                handle: handle as usize,
                path: path.clone(),
                mac,
            });
            CONNECTED_COUNT.store(pads.len() as u32, Ordering::Release);
        }

        log::info(&format!(
            "hid: connected {} ({}, report={} B, hw_calib={})",
            model.name(),
            if bluetooth { "Bluetooth" } else { "USB" },
            caps.input_len,
            calibration.hardware_calibrated,
        ));

        let shared_path = Arc::new(path);
        let handle_val = handle as usize;
        let spawned = thread::Builder::new()
            .name(format!("palmtree-hid-{id}"))
            .spawn(move || {
                reader_loop(id, handle_val, shared_path, caps.input_len, caps.feature_len, bluetooth, model, calibration);
            });
        match spawned {
            Ok(h) => READER_THREADS.lock().unwrap_or_else(PoisonError::into_inner).push(h),
            Err(e) => {
                log::error(&format!("hid: failed to spawn reader thread: {e}"));
                remove_pad(id, handle_val);
            }
        }
    }
}

fn remove_pad(id: u64, handle_val: usize) {
    {
        let mut pads = OPEN_PADS.lock().unwrap_or_else(PoisonError::into_inner);
        pads.retain(|p| p.id != id);
        CONNECTED_COUNT.store(pads.len() as u32, Ordering::Release);
    }
    unsafe { CloseHandle(handle_val as HANDLE) };
    if !STOPPING.load(Ordering::Acquire) {
        wake_scan();
    }
}

#[allow(clippy::too_many_arguments)]
fn reader_loop(
    id: u64,
    handle_val: usize,
    path: Arc<Vec<u16>>,
    input_len: usize,
    feature_len: usize,
    bluetooth: bool,
    model: DualSenseModel,
    mut calibration: ImuCalibration,
) {
    let handle = handle_val as HANDLE;
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        log::error("hid: CreateEventW failed for reader thread");
        remove_pad(id, handle_val);
        return;
    }

    let mut buf = vec![0u8; input_len.max(78)];
    let mut ts_tracker = TimestampTracker::new();
    let mut processor = GyroProcessor::new();
    let mut last_wall = Instant::now();
    let start_wall = Instant::now();
    let mut tried_bt_rw_wake = false;
    let mut bad_crc_logged = false;
    let mut prev_mute_held: Option<bool> = None;

    while !STOPPING.load(Ordering::Acquire) {
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let mut bytes_read = 0u32;

        let ok = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut bytes_read,
                &mut overlapped,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                log::info(&format!("hid: {} read error {err}; disconnecting", model.name()));
                break;
            }
            let wait_ok = unsafe { GetOverlappedResultEx(handle, &overlapped, &mut bytes_read, READ_TIMEOUT_MS, 0) };
            if wait_ok == 0 {
                let werr = unsafe { GetLastError() };
                if werr == WAIT_TIMEOUT || werr == ERROR_IO_INCOMPLETE {
                    unsafe { CancelIoEx(handle, &overlapped) };
                    // Drain cancellation so `overlapped` isn't left live on the stack.
                    let mut ignored = 0u32;
                    let _ = unsafe { GetOverlappedResultEx(handle, &overlapped, &mut ignored, 100, 0) };
                    if STOPPING.load(Ordering::Acquire) {
                        break;
                    }
                    // Verify device is still present on quiet timeout.
                    if bluetooth {
                        let mut probe = vec![0u8; feature_len.max(64)];
                        if !get_feature(handle, FEATURE_ID_CALIBRATION, &mut probe) {
                            log::info(&format!("hid: {} Bluetooth pad went quiet/offline", model.name()));
                            break;
                        }
                    }
                    continue;
                }
                log::info(&format!("hid: {} overlapped result error {werr}; disconnecting", model.name()));
                break;
            }
        }

        let n = bytes_read as usize;
        if n == 0 {
            continue;
        }
        match parse_input_report(&buf[..n], bluetooth) {
            ParseOutcome::ShortBluetoothReport => {
                if !tried_bt_rw_wake {
                    tried_bt_rw_wake = true;
                    log::info("hid: Bluetooth pad in short 0x01 mode; requesting Feature Report 0x05 via brief shared RW handle");
                    if let Some(cal) = wake_bt_feature_0x05(&path, feature_len) {
                        calibration = cal;
                        log::info("hid: obtained factory IMU calibration during BT wake");
                    }
                }
            }
            ParseOutcome::BadCrc => {
                if !bad_crc_logged {
                    bad_crc_logged = true;
                    log::warn("hid: dropped Bluetooth report with invalid CRC-32");
                }
            }
            ParseOutcome::Ignored => {}
            ParseOutcome::Sample(raw) => {
                let now = Instant::now();
                let fallback_dt = now.duration_since(last_wall).as_secs_f32();
                last_wall = now;
                let dt_s = ts_tracker.step(raw.sensor_timestamp, fallback_dt);

                HID_L2_BITS.store(raw.l2_analog.to_bits(), Ordering::Relaxed);

                let cfg = LIVE_CONFIG.load();
                let mute_rising = matches!(prev_mute_held, Some(false)) && raw.mute_held;
                prev_mute_held = Some(raw.mute_held);
                if mute_rising
                    && cfg.controller_toggle == ControllerToggle::Mute
                    && crate::game::state::is_window_focused()
                    && try_queue_mute_toggle()
                {
                    PAD_TOGGLE_PENDING.store(true, Ordering::Release);
                    log::debug("hid: DualSense Mute button pressed (queued gyro toggle)");
                }

                let sample = ImuSample {
                    gyro_rad_s: calibration.gyro_to_rad_s(raw.gyro),
                    accel_g: calibration.accel_to_g(raw.accel),
                    dt_s,
                    l2_analog: raw.l2_analog,
                    l1_held: raw.l1_held,
                };
                let aiming = AIMING_ACTIVE.load(Ordering::Acquire);
                let now_us = now.duration_since(start_wall).as_micros() as u64;
                if let Some((dh, dp)) = processor.process_sample(&sample, &cfg, aiming, now_us) {
                    ATOMIC_DELTA.add_rad(dh, dp);
                }
            }
        }
    }

    unsafe { CloseHandle(event) };
    log::info(&format!(
        "hid: disconnected {} ({})",
        model.name(),
        if bluetooth { "Bluetooth" } else { "USB" }
    ));
    remove_pad(id, handle_val);
}
