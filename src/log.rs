//! Thread-safe file logger writing `palmtree_gyro.log` beside the DLL.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::fs::{File, OpenOptions};
#[cfg(windows)]
use std::io::Write;
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};
#[cfg(windows)]
use std::time::Instant;

static DEBUG_ENABLED: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
static START: OnceLock<Instant> = OnceLock::new();
#[cfg(windows)]
static LOG_FILE: OnceLock<Mutex<File>> = OnceLock::new();

pub fn init(dir: &Path) {
    #[cfg(windows)]
    {
        let _ = START.get_or_init(Instant::now);
        let path = dir.join("palmtree_gyro.log");
        if let Ok(file) = OpenOptions::new().create(true).write(true).truncate(true).open(path) {
            let _ = LOG_FILE.set(Mutex::new(file));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
    }
}

pub fn set_debug(on: bool) {
    DEBUG_ENABLED.store(on, Ordering::Relaxed);
}

#[allow(dead_code)]
pub fn debug_enabled() -> bool {
    DEBUG_ENABLED.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn write_line(level: &str, msg: &str) {
    let Some(mutex) = LOG_FILE.get() else { return };
    let elapsed = START.get().map_or(0.0, |s| s.elapsed().as_secs_f64());
    if let Ok(mut file) = mutex.lock() {
        let _ = writeln!(file, "[{elapsed:9.3}s] [{level}] {msg}");
        let _ = file.flush();
    }
}

#[cfg(not(windows))]
fn write_line(_level: &str, _msg: &str) {}

pub fn info(msg: &str) {
    write_line("INFO", msg);
}

pub fn warn(msg: &str) {
    write_line("WARN", msg);
}

pub fn error(msg: &str) {
    write_line("ERROR", msg);
}

pub fn debug(msg: &str) {
    if DEBUG_ENABLED.load(Ordering::Relaxed) {
        write_line("DEBUG", msg);
    }
}
