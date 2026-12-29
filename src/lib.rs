//! Palmtree Gyro — Direct 1:1 DualSense & DualSense Edge gyro aiming mod for GTA VI on PC.

pub mod config;
pub mod dualsense;
pub mod game;
pub mod gyro;
pub mod log;

#[cfg(windows)]
mod windows_entry {
    #[cfg(not(test))]
    use std::ffi::{OsString, c_void};
    #[cfg(not(test))]
    use std::os::windows::ffi::OsStringExt;
    #[cfg(not(test))]
    use std::path::PathBuf;
    #[cfg(not(test))]
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    #[cfg(not(test))]
    use std::thread;
    #[cfg(not(test))]
    use std::time::{Duration, Instant};

    #[cfg(not(test))]
    use windows_sys::Win32::Foundation::HMODULE;
    #[cfg(not(test))]
    use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};

    #[cfg(not(test))]
    use crate::config::watcher::ConfigWatcher;
    #[cfg(not(test))]
    use crate::dualsense::win_hid;
    use crate::game::image::{CoroqTitle, set_given_base};
    #[cfg(not(test))]
    use crate::game::image::find_game_image;
    #[cfg(not(test))]
    use crate::game::{ENGINE_TIME_MS, hook, peek};
    #[cfg(not(test))]
    use crate::log;

    #[cfg(not(test))]
    static SELF_MODULE: AtomicUsize = AtomicUsize::new(0);
    #[cfg(not(test))]
    static SHUTDOWN: AtomicBool = AtomicBool::new(false);

    #[cfg(not(test))]
    const DLL_PROCESS_ATTACH: u32 = 1;
    #[cfg(not(test))]
    const DLL_PROCESS_DETACH: u32 = 0;

    #[cfg(not(test))]
    fn dll_directory() -> PathBuf {
        let hmod = SELF_MODULE.load(Ordering::Acquire) as HMODULE;
        let mut buf = vec![0u16; 32_768];
        let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return PathBuf::from(".");
        }
        let path = PathBuf::from(OsString::from_wide(&buf[..len]));
        path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
    }

    #[cfg(not(test))]
    fn wait_for_engine_tick(base: usize) {
        let initial = peek::r32(base + ENGINE_TIME_MS);
        let deadline = Instant::now() + Duration::from_secs(15);
        while !SHUTDOWN.load(Ordering::Acquire) && Instant::now() < deadline {
            let now = peek::r32(base + ENGINE_TIME_MS);
            if now != 0 && now != initial {
                log::info(&format!("bootstrap: engine clock ticking ({initial} -> {now} ms)"));
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        log::info("bootstrap: proceeding after engine clock wait timeout");
    }

    #[cfg(not(test))]
    fn bootstrap_main() {
        let dir = dll_directory();
        log::init(&dir);
        log::info(&format!(
            "palmtree_gyro v{} starting (dir={})",
            env!("CARGO_PKG_VERSION"),
            dir.display()
        ));

        let watcher = ConfigWatcher::init(&dir);

        // Wait for the launcher to map GTA VI 1.0.2.1 (up to 10 minutes).
        let find_deadline = Instant::now() + Duration::from_secs(600);
        let found = loop {
            if SHUTDOWN.load(Ordering::Acquire) {
                log::info("bootstrap: shutdown requested before game image appeared");
                return;
            }
            if let Some(res) = find_game_image() {
                break Some(res);
            }
            if Instant::now() >= find_deadline {
                break None;
            }
            thread::sleep(Duration::from_millis(100));
        };

        let Some((base, image_size, rule)) = found else {
            log::error("bootstrap: GTA VI 1.0.2.1 image not found within 10 minutes; standing down");
            return;
        };
        log::info(&format!(
            "bootstrap: found GTA VI 1.0.2.1 at {base:#x} (SizeOfImage={image_size:#x}, via {rule})"
        ));

        // Wait until the title clock ticks so Tequila mouselook and startup mods (e.g. truekeys)
        // finish placing their entry/call hooks before we chain onto LOOK_PULL call sites.
        wait_for_engine_tick(base);
        if SHUTDOWN.load(Ordering::Acquire) {
            return;
        }

        // Start DualSense shared read-only HID scanner (also polls palmtree_gyro.ini).
        win_hid::start(watcher);

        // Install tear-free call-site hooks chaining to existing targets.
        if let Err(err) = hook::install_hooks(base, image_size) {
            log::error(&format!("bootstrap: failed to install LOOK_PULL call-site hooks: {err}"));
            win_hid::stop();
            return;
        }

        log::info("bootstrap: palmtree_gyro ready (on-foot weapon aiming only; disabled in vehicles)");
    }

    /// Optional launcher callback used by Coroq when mapping the game image.
    /// Return codes: 0 = accepted, 1 = unknown struct/version, 2 = rejected image.
    #[no_mangle]
    pub extern "system" fn coroq_on_title_mapped(title: *const CoroqTitle) -> i32 {
        if title.is_null() {
            return 1;
        }
        let info = unsafe { &*title };
        if info.struct_size < std::mem::size_of::<CoroqTitle>() as u32 || info.version != 1 {
            return 1;
        }
        match set_given_base(info.image_base as usize, info.image_size) {
            Ok(()) => 0,
            Err(_) => 2,
        }
    }

    #[cfg(not(test))]
    #[no_mangle]
    pub extern "system" fn DllMain(module: HMODULE, reason: u32, reserved: *mut c_void) -> i32 {
        match reason {
            DLL_PROCESS_ATTACH => {
                SELF_MODULE.store(module as usize, Ordering::Release);
                unsafe { DisableThreadLibraryCalls(module) };
                // Never run SetupDi, Sleep, or file I/O under the Windows loader lock.
                let _ = thread::Builder::new()
                    .name("palmtree-boot".into())
                    .spawn(bootstrap_main);
            }
            DLL_PROCESS_DETACH if reserved.is_null() => {
                SHUTDOWN.store(true, Ordering::Release);
                hook::uninstall_hooks();
                win_hid::stop();
            }
            _ => {}
        }
        1
    }
}
