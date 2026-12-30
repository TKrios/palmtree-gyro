# Palmtree Gyro

Direct 1:1 **DualSense** and **DualSense Edge** gyro aiming mod for **GTA VI on PC** (Xbox Series 1.0.2.1 `game_scarlett_master.exe` compatibility runtimes).

Download the latest release (`palmtree-gyro-v1.0.0-win64.zip`) from [**Releases**](https://github.com/TKrios/palmtree-gyro/releases/latest).

Gyro aiming activates **strictly while aiming a weapon on foot** (firearms & throwables, including cover aim and toggle-to-aim). It stays completely disabled in vehicles (never triggered by L2 braking/reversing or drive-by controls), menus, pause screens, weapon wheels, cutscenes, fishing/pool minigames, non-weapon gadgets (fishing rod, flashlight), or while unarmed (such as NPC focus/dialogue).

---

## Features

- **True 1:1 direct camera injection** — hooks the two `LOOK_PULL` camera call sites (`0x0322_0CD3` & `0x0420_A142`) and writes calibrated heading/pitch radians straight into `LookInputBlock` with zero right-stick emulation. Right-stick aiming continues to work simultaneously.
- **Full Tequila coexistence** — loads as a standalone `.dll` without replacing or disabling Tequila's built-in DualSense adaptive triggers, haptics, rumble, lightbar, or speaker. Chains cleanly alongside Tequila's `mouselook` and `truekeys`.
- **Shared read-only HID IMU driver** — supports DualSense (`054C:0CE6`) and DualSense Edge (`054C:0DF2`) over **USB** (`0x01`) and **Bluetooth** (`0x31` with `0xA1`-seeded IEEE CRC-32 verification), including factory calibration (`0x05`), 3 MHz hardware timestamps, and USB/Bluetooth MAC deduplication. Never sends output reports.
- **World-space yaw & signal processing** — gravity-compensated world-space yaw (tilt-invariant), stationary auto-zero drift cancellation (paused while aiming so slow tracking never induces drift), continuous deadzone, 4-sample soft tiered smoothing (smooth micro-aim, raw fast flicks), optical live-FOV scope zoom scaling, and an ADS settle delay (`ads_settle_ms`) to absorb adaptive-trigger pull bumps.
- **On-the-fly controller toggle** — press the DualSense **Mic Mute** button to pause or resume gyro anytime (`controller_toggle = mute`, enabled by default; set to `none` to disable).
- **Hot-reloading `palmtree_gyro.ini`** — automatically created next to `palmtree_gyro.dll` on first launch and reloaded within ~1 second whenever edited.
- **Zero external runtime dependencies** — standalone x64 Windows DLL importing only built-in Windows system libraries.

---

## Compatibility

Targets GTA VI Xbox Series 1.0.2.1 (`TimeDateStamp = 0x6AF783D4`) across common PC launchers:

- **Tequila** (Classic `larp` & Native `tequila-pc`)
- **Vodka / Vodka Continued**
- **Beer**
- **LarpCity**
- **VIctory**
- **Darner**
- **Coroq** (exports `coroq_on_title_mapped`)

Works with or without `ViceHook.dll` installed. On an unrecognized game build, the mod logs a message to `palmtree_gyro.log` and stands down safely without crashing.

---

## Installation

1. Download **`palmtree-gyro-v1.0.0-win64.zip`** from [Releases](https://github.com/TKrios/palmtree-gyro/releases/latest) and extract it.
2. Copy `palmtree_gyro.dll` (and optionally `palmtree_gyro.ini` — it is also auto-generated on first run) into your launcher's `mods\` folder:
   - **Tequila**: `<tequila folder>\mods\palmtree_gyro.dll`
   - **Other launchers**: `<launcher folder>\mods\palmtree_gyro.dll`
3. Connect your DualSense or DualSense Edge via **USB** or **Bluetooth** and launch GTA VI.
4. *(Recommended)* Set targeting mode to **Free Aim** in GTA VI settings for the best gyro aiming feel.

---

## Configuration (`palmtree_gyro.ini`)

Edit `palmtree_gyro.ini` beside `palmtree_gyro.dll` at any time — changes hot-reload automatically within ~1 second while the game is running. Existing `v1.0.0` INI files remain compatible (omitted new keys automatically use defaults).

### `[general]`

| Key | Default | Range / Values | Description |
| --- | --- | --- | --- |
| `enabled` | `true` | `true` / `false` | Master enable switch for gyro aiming. |
| `toggle_vk` | `0` | `0`–`255` (dec or `0x` hex) | Optional Windows virtual-key hotkey to toggle gyro (`0` = disabled, `0x76` = `F7`). |
| `controller_toggle` | `mute` | `mute` \| `none` | DualSense button to toggle gyro on/off while focused (`mute` = Mic Mute button; `none` = disabled). |
| `debug_log` | `false` | `true` / `false` | Write detailed diagnostics (weapon hash, `fire_type`, minigame flag, live FOV, zoom scales, lock/wheel flags) to `palmtree_gyro.log`. |

### `[gyro]`

| Key | Default | Range / Values | Description |
| --- | --- | --- | --- |
| `sensitivity` | `0.85` | `0.05`–`20.0` | Natural sensitivity scale (`1.0` = 1:1 physical angle to camera angle; `0.85` = calmer default). |
| `vertical_ratio` | `0.55` | `0.10`–`4.0` | Vertical sensitivity multiplier relative to horizontal (`0.55` matches 16:9 feel and wrist pitch). |
| `yaw_space` | `world` | `world` \| `yaw` \| `roll` \| `combined` | Horizontal yaw projection (`world` = gravity-compensated world-up axis, recommended). |
| `zoom_scale` | `true` | `true` / `false` | Scale gyro speed with scope/camera zoom using live gameplay FOV and `LookInputBlock` zoom (takes the smaller multiplier without double-scaling). |
| `zoom_reference_fov` | `45.0` | `20.0`–`90.0` | Vertical FOV (degrees) where optical scope scaling begins. `45.0` keeps normal over-the-shoulder ADS at `1.0x`. |
| `zoom_scale_strength` | `1.2` | `0.0`–`2.0` | Exponent for optical `tan(fov/2)` scaling (`1.2` = extra-steady scopes, `1.0` = exact focal-length match, `< 1.0` faster scoped flicks). |
| `zoom_min_scale` | `0.05` | `0.02`–`1.0` | Minimum zoom multiplier floor so extreme sniper magnification never feels frozen. |
| `invert_x` | `false` | `true` / `false` | Invert horizontal gyro axis. |
| `invert_y` | `false` | `true` / `false` | Invert vertical gyro axis. |
| `deadzone_rad_s` | `0.02` | `0.0`–`0.50` | Continuous subtracted deadzone (rad/s) to suppress hand tremor. |
| `smoothing_threshold_rad_s` | `0.15` | `0.0`–`1.0` | Soft tiered smoothing threshold (rad/s); `0.0` disables smoothing. Smooths fine aim while keeping fast flicks raw. |
| `auto_calibrate_drift` | `true` | `true` / `false` | Slowly tracks and subtracts resting gyro zero-rate bias drift while stationary (adapting pauses during aiming). |

### `[aiming]`

| Key | Default | Range / Values | Description |
| --- | --- | --- | --- |
| `aim_threshold` | `0.05` | `0.05`–`1.0` | Minimum resolved aim action value required to engage gyro. |
| `ads_settle_ms` | `40` | `0`–`200` | Delay (ms) after entering ADS before gyro engages, absorbing trigger-pull bump. |
| `require_weapon` | `true` | `true` / `false` | Require an equipped firearm or throwable in the right hand (prevents gyro on unarmed NPC focus, fishing rod, and flashlight). |
| `allow_binoculars` | `false` | `true` / `false` | Also enable gyro when aiming binoculars on foot. |
| `blocked_weapons` | *(empty)* | Up to 16 hashes (hex/dec) | Optional comma-separated weapon hashes to always disable gyro for (find hashes in `palmtree_gyro.log` with `debug_log = true`). |

---

## Troubleshooting

- **Check the log**: Open `palmtree_gyro.log` in the same folder as `palmtree_gyro.dll`. On a healthy startup it logs image detection (`0x6AF783D4`), DualSense connection (`hw_calib=true`), installation of both `LOOK_PULL` call-site hooks, and live gameplay FOV reader status.
- **Enable verbose logging**: Set `debug_log = true` in `palmtree_gyro.ini` to see live `ACTIVE`/`IDLE` transitions, `weapon_hash`, `fire_type`, `minigame` state, live camera FOV, `LookInputBlock` zoom scales (`+0x20`/`+0x30`), and effective zoom multipliers (also logged whenever scoped FOV shifts by ≥ 2°).
- **Scoped sensitivity tuning**: If high-zoom scopes feel slightly too slow, lower `zoom_scale_strength` (e.g. `0.75`) or raise `zoom_min_scale` (e.g. `0.10`). If still too sensitive, raise `zoom_scale_strength` (e.g. `1.25`).
- **Bluetooth stays quiet / no gyro**: The mod requests Feature Report `0x05` to switch Bluetooth DualSense pads from short `0x01` reports to full `0x31` IMU reports (with a one-shot shared RW fallback if needed). If another input wrapper holds the device exclusively, close it or test over USB.
- **Right stick / adaptive triggers / mouse look**: All continue working concurrently — Palmtree Gyro never grabs exclusive HID access and never writes HID output reports.
- **Clean disable**: Press the DualSense Mic Mute button, set `enabled = false` in `palmtree_gyro.ini`, bind `toggle_vk`, or remove `palmtree_gyro.dll` from your `mods\` folder. If you use the Mic Mute button for voice chat, set `controller_toggle = none`.

---

## Building from Source

```bash
# Run unit tests & clippy (Linux / macOS / Windows)
cargo test --all-targets
cargo clippy --all-targets -- -D warnings

# Build Windows x64 DLL natively (MSVC)
cargo build --release --target x86_64-pc-windows-msvc

# Cross-compile Windows x64 DLL (Linux with mingw-w64)
cargo build --release --target x86_64-pc-windows-gnu
```

The release DLL is written to `target/<target>/release/palmtree_gyro.dll`.

---

## Clean-Room Notice

This repository contains **no Rockstar Games assets, executables, archives, keys, or proprietary SDK files**. You must supply your own copy of the game runtime.

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`) — a strong copyleft open-source license. See [LICENSE](LICENSE) for the full text.
