# ResMatch

[English](./README.md) | [简体中文](./README.zh-CN.md)

A Windows utility that switches the screen resolution automatically based on the running process.

While a target program is running, ResMatch switches the desktop resolution to match that program. When the program exits, the desktop returns to its original resolution and refresh rate. When the desktop resolution matches the game resolution, the game's fullscreen mode no longer triggers a display mode change, which fixes the occasional failure to switch back to the game with Alt+Tab.

The first use case is CS2, with a desktop resolution of 2560×1440 and a game resolution of 1920×1200.

## Features

- **Automatic switching and restoring**: the resolution switches when the target process is detected, and is restored about 3 seconds after the process exits. A process that briefly disappears and comes back does not trigger a restore.
- **Rule table**: each rule maps a process to a resolution. Multiple rules can be configured. When several rules match at the same time, the first one in configuration order is used. Process names are compared without regard to case.
- **Refresh rate policy**: by default the current desktop refresh rate is kept. A specific value can also be set in a rule.
- **Recovery from failures**: the desktop resolution is protected at three levels.
  - It is restored on a normal exit.
  - If the utility is terminated by force, the desktop is restored the next time it starts.
  - Display-mode changes are also persisted to the registry, so exclusive-fullscreen games do not snap the desktop back to the old mode on Alt+Tab; the original mode is written back on restore, and startup self-healing repairs it after an abnormal shutdown.
- **No change when the resolution already matches**: if the desktop resolution already equals the target resolution, the utility makes no change, and it leaves the desktop alone after the program exits.
- **Primary monitor only**, with no dependence on the GPU vendor, no administrator privileges, and no network access.
- **Logging**: records detected target processes, successful and failed switches, successful and failed restores, and the self-healing performed at startup. Logs are written to one file per day, and the most recent 7 days are kept.

### Desktop application `resmatch`

- **Main window**: shows the current state (monitoring, switched, or paused), the current desktop resolution and refresh rate, the matched rule, the rule list, and recent log entries.
- **Rule management**: rules are added by picking a running process and a resolution supported by the monitor. Each rule can be enabled, disabled, and deleted.
- **System tray**: the icon uses three colors for monitoring, switched, and paused. The menu offers showing the main window, pausing or resuming, restoring the resolution immediately, and quitting.
- **Background operation**: closing the main window keeps the program running. The program exits only through the tray menu item Quit.
- **Global hotkey**: Ctrl+Alt+R restores the resolution and pauses monitoring.
- **Start at login**: on by default; it can be turned off in Settings. Display settings are persisted to the registry, so auto-start lets self-healing restore the original mode after an abnormal shutdown.
- **Single instance**: only one instance can run at a time.

## Development status

| Module | Status |
|---|---|
| `resmatch-core` | Unit tests cover the state machine, rules, state file, and process detection. The resolution switching and restoring logic has been verified on Windows, and Alt+Tab switches back to the game reliably |
| `resmatch-gui` | The code is complete and passes compilation checks. It has not yet been run on Windows |

The desktop application must be built on Windows first. See [Build](#build) below.

## Architecture

The project is written in Rust and organized as a Cargo workspace with two crates divided by responsibility. The core logic does not depend on any UI framework.

```
ResMatch/
├── Cargo.toml              # Workspace configuration and dependency versions
├── crates/
│   ├── resmatch-core/      # Core logic, independent of the UI
│   └── resmatch-gui/      # Desktop application
├── docs/                   # Requirements, development plan, and build guide
└── tools/                  # Helper scripts for cross-compilation
```

### `resmatch-core`

| Module | Responsibility |
|---|---|
| `monitor.rs` | The state machine. Decides the next action from process detection results and makes no system calls |
| `rules.rs` | Rule data structures and validation, plus reading and writing the configuration file |
| `persist.rs` | Reads and writes the state file, which records a desktop that has been switched and not yet restored |
| `display.rs` | Reads, enumerates, validates, switches, and restores display modes |
| `process.rs` | Detects processes by name |
| `ops.rs` | Combines the modules above into the complete switch, restore, and startup self-healing flows |
| `log.rs` | Log events and log file output |
| `instance.rs` | Single-instance operation |

The state machine has three states: Idle, Applied, and Paused.

```
Idle
  │ Target process detected
  │   ├─ Desktop already at the target resolution → stay Idle, no change
  │   └─ A switch is needed → record the original display mode → switch → Applied
  ▼
Applied
  │ Target process absent in two consecutive checks → restore → Idle
  │ User pauses → restore → Paused
  ▼
Paused
  │ User resumes → Idle
```

### Key design decisions

- **The state file is written before the display mode is switched.** If the write fails, no switch happens. If the switch fails, the state file is reverted. The desktop therefore never ends up switched without a record of how to restore it.
- **Display-mode changes are persisted to the registry.** The system calls use `CDS_UPDATEREGISTRY` so the persistent desktop mode always matches the current one and exclusive-fullscreen games do not revert to an old resolution on Alt+Tab; the original mode is written back on restore. After an abnormal power loss, enable auto-start (or launch the app once) so self-healing restores the original mode.
- **A failed restore leads to the paused state**, and the restore record is kept, so the utility does not retry on every cycle. The restore is attempted again at the next startup.
- **Refresh rate matching allows a tolerance of 1 Hz**, which covers systems that report 60 Hz as 59 Hz.

- **Pause monitoring before changing the resolution**: while the target program is running, the tool switches the desktop back to the resolution in the matching rule.

## Technology stack

| Purpose | Dependencies | Versions |
|---|---|---|
| Display mode switching | `windows` (`EnumDisplaySettingsW`, `ChangeDisplaySettingsExW`) | 0.101.0 |
| Process detection | `sysinfo` | 0.40.5 |
| Configuration file | `serde`, `toml` | 1.0.230, 1.2.3 |
| State file | `serde_json` | 1.0.157 |
| Logging | `log`, `jiff` | 0.4.35, 1.1.1 |
| UI framework | `gpui`, `gpui_platform` | 0.3.0 |
| System tray | `tray-icon`, `muda` | 0.28.0, 0.22.3 |
| Global hotkey | `global-hotkey` | 0.11.0 |
| Start at login | `auto-launch` | 0.6.1 |

Every direct dependency is pinned to an exact version in `Cargo.toml`, and `Cargo.lock` is committed so that builds are reproducible. The UI framework has not reached version 1.0, so changes need to be re-verified before upgrading it.

## Configuration file

The configuration file is located at `%APPDATA%\ResMatch\config.toml`.

```toml
[settings]
autostart = true

[[rules]]
process = "cs2.exe"
width = 1920
height = 1200
refresh = "match"
enabled = true
```

| Field | Meaning |
|---|---|
| `autostart` | Whether to start automatically at login |
| `process` | Target process name, including the `.exe` suffix on Windows |
| `width`, `height` | Target resolution |
| `refresh` | `match` keeps the current desktop refresh rate. A specific value can be given instead |
| `enabled` | When `false`, the rule is skipped during matching |

The resolution you need must already exist in the system or the GPU control panel. ResMatch does not create custom resolutions.

## Files created at runtime

| File | Location | Contents |
|---|---|---|
| `config.toml` | `%APPDATA%\ResMatch\` | Rules and settings |
| `state.json` | `%APPDATA%\ResMatch\` | Record of a desktop resolution that still needs to be restored |
| `resmatch-<date>.log` | `%APPDATA%\ResMatch\logs\` | Logs, with the most recent 7 days kept |
| `resmatch.lock` | `%APPDATA%\ResMatch\` | Lock file for single-instance operation |

## Build

### Requirements

- Stable Rust toolchain
- Windows 10 version 1809 or later
- Visual Studio Build Tools with the Desktop development with C++ workload, required to build the desktop application

### Build

```powershell
cargo build --release -p resmatch-gui
```

After running it for the first time, click Add rule in the main window, pick the target program from the running processes, and then pick the target resolution.

The executable is located at `target\release\resmatch.exe`.

The desktop application must be built on Windows. The UI framework uses DirectX 11 on Windows, and building it requires `fxc.exe`, which ships with Windows and runs only on Windows, to precompile shaders.

Once the shader files have been obtained, cross-compilation from macOS is also possible. See the [build guide](./docs/构建说明.md) (in Chinese).

### Run tests

```powershell
cargo test --workspace
```

## Documentation

The documents below are written in Chinese.

- [Product requirements](./docs/PRD.md)
- [Development plan](./docs/开发方案.md)
- [Build guide](./docs/构建说明.md)

## License

This project is licensed under the [MIT + NO CLAUDE License (MITNC-1.0)](./LICENSE). Beyond the standard MIT terms, it adds an exclusion clause: no license is granted to Anthropic or its affiliates, or to anyone acting on Anthropic's behalf, and the work (including derived datasets and model weights) must not be provided to such excluded parties. This is a custom license, so GitHub displays it as NOASSERTION rather than standard MIT.

## Known limitations

- The first version operates on the primary monitor only. On a multi-monitor setup it does not follow the monitor that holds the target program.
- After the desktop resolution is lowered, desktop icons and windows may move. This is system behavior, and ResMatch does not handle it.
- When a rule is added in the desktop application, the refresh rate is fixed to follow the desktop. To specify a value, edit the `refresh` field in the configuration file directly.
- macOS and Linux are not supported. ResMatch does not change in-game settings or the scaling settings of the GPU.
