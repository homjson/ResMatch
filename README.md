# ResMatch

[简体中文](#功能) | [English](#features)

按进程自动切换屏幕分辨率的 Windows 工具。

在目标程序运行期间，ResMatch 把桌面分辨率切换为该程序的分辨率；程序退出后，桌面自动恢复为原来的分辨率与刷新率。桌面分辨率与游戏分辨率一致时，游戏的“全屏”不再触发显示模式切换，从而解决 Alt+Tab 偶发无法切回游戏的问题。

首个使用场景是 CS2：桌面分辨率为 2560×1440，游戏分辨率为 1920×1200。

## 功能

- **自动切换与恢复**：检测到目标进程时切换分辨率，进程退出约 3 秒后恢复。进程短暂消失又重新出现时不会误恢复。
- **规则表**：一条规则描述“哪个进程对应哪个分辨率”，可以配置多条规则，同一时间多条规则命中时取配置顺序靠前的一条。进程名比较不区分大小写。
- **刷新率策略**：默认跟随桌面当前刷新率，也可以在规则中指定数值。
- **异常恢复**：桌面分辨率有三层保护。
  - 正常退出时恢复。
  - 工具被强制结束时，下次启动自动恢复。
  - 显示设置不写入注册表，重启电脑后自动回到原值。
- **已是目标分辨率时不做改动**：桌面分辨率本来就等于目标分辨率时，工具不切换，程序退出后也不改动桌面。
- **只操作主显示器**，不依赖显卡品牌，不需要管理员权限，不访问网络。
- **日志**：记录检测到目标进程、切换成功与失败、恢复成功与失败、启动时的自愈操作。日志按天写入文件，保留最近 7 天。

### 图形界面程序 `resmatch`

- **主窗口**：显示当前状态（监听中、已切换、已暂停）、桌面当前的分辨率与刷新率、命中的规则、规则列表和最近日志。
- **规则管理**：从正在运行的进程和显示器支持的分辨率中点选，完成添加；每条规则可以启用、停用和删除。
- **系统托盘**：图标用三种颜色区分监听中、已切换、已暂停。菜单包括显示主窗口、暂停或继续、立即恢复分辨率、退出。
- **后台运行**：关闭主窗口后程序继续运行，只有通过托盘菜单的“退出”才会结束程序。
- **全局热键**：Ctrl+Alt+R 恢复分辨率并暂停。
- **开机自动启动**：默认关闭，在主窗口中开启。
- **单实例**：同一时间只允许一个实例运行。

## 开发状态

| 模块 | 状态 |
|---|---|
| `resmatch-core` | 单元测试覆盖状态机、规则、状态文件与进程检测；分辨率切换与恢复逻辑已在 Windows 上实际运行验证，反复 Alt+Tab 可以正常切回游戏 |
| `resmatch-gui` | 代码已完成并通过编译检查，尚未在 Windows 上实际运行 |

图形界面程序需要先在 Windows 上构建，构建方法见下文“构建”。

## 架构

项目使用 Rust 编写，采用 Cargo workspace，按职责划分为两个 crate。核心逻辑不依赖任何界面框架。

```
ResMatch/
├── Cargo.toml              # workspace 配置与依赖版本
├── crates/
│   ├── resmatch-core/      # 核心逻辑，不依赖界面
│   └── resmatch-gui/      # 图形界面程序
├── docs/                   # 需求、开发方案与构建说明
└── tools/                  # 交叉编译辅助脚本
```

### `resmatch-core`

| 模块 | 职责 |
|---|---|
| `monitor.rs` | 状态机。根据进程检测结果决定下一步动作，不进行任何系统调用 |
| `rules.rs` | 规则的数据结构、校验，以及配置文件的读写 |
| `persist.rs` | 读写状态文件，记录“已切换、尚未恢复”的桌面状态 |
| `display.rs` | 读取、枚举、验证、切换与恢复显示模式 |
| `process.rs` | 按名称检测进程 |
| `ops.rs` | 组合以上模块，完成切换、恢复与启动自愈的完整流程 |
| `log.rs` | 日志事件与日志文件输出 |
| `instance.rs` | 单实例运行 |

状态机有三种状态：监听中（Idle）、已切换（Applied）、已暂停（Paused）。

```
Idle（监听中）
  │ 检测到目标进程
  │   ├─ 桌面已是目标分辨率 → 保持 Idle，不做改动
  │   └─ 需要切换 → 记录原显示模式 → 切换 → Applied
  ▼
Applied（已切换）
  │ 目标进程连续两次检查都不存在 → 恢复 → Idle
  │ 用户选择暂停 → 恢复 → Paused
  ▼
Paused（已暂停）
  │ 用户选择继续 → Idle
```

### 关键设计

- **切换前先写入状态文件，再切换显示模式。** 写入失败时不切换；切换失败时把状态文件改回。因此不会出现桌面已经切换、却没有留下恢复记录的情况。
- **显示设置不写入注册表。** 调用系统接口时不使用写入注册表的标志，这是重启电脑后分辨率自动恢复的依据。
- **恢复失败时进入暂停状态**，并保留恢复记录，避免每个周期重复尝试。下次启动时再次尝试恢复。
- **刷新率匹配允许 1 Hz 的误差**，兼容系统把 60 Hz 报告为 59 Hz 的情况。

## 技术栈

| 用途 | 依赖 | 版本 |
|---|---|---|
| 显示模式切换 | `windows`（`EnumDisplaySettingsW`、`ChangeDisplaySettingsExW`） | 0.101.0 |
| 进程检测 | `sysinfo` | 0.40.5 |
| 配置文件 | `serde`、`toml` | 1.0.230、1.2.3 |
| 状态文件 | `serde_json` | 1.0.157 |
| 日志 | `log`、`jiff` | 0.4.35、1.1.1 |
| 界面框架 | `gpui`、`gpui_platform` | 0.3.0 |
| 系统托盘 | `tray-icon`、`muda` | 0.28.0、0.22.3 |
| 全局热键 | `global-hotkey` | 0.11.0 |
| 开机自启动 | `auto-launch` | 0.6.1 |

所有直接依赖都在 `Cargo.toml` 中精确锁定版本，并通过提交 `Cargo.lock` 保证构建可复现。界面框架尚未发布 1.0，升级版本前需要重新验证。

## 配置文件

配置文件位于 `%APPDATA%\ResMatch\config.toml`。

```toml
[settings]
autostart = false

[[rules]]
process = "cs2.exe"
width = 1920
height = 1200
refresh = "match"
enabled = true
```

| 字段 | 含义 |
|---|---|
| `autostart` | 是否开机自动启动 |
| `process` | 目标进程名，Windows 上带有 `.exe` 后缀 |
| `width`、`height` | 目标分辨率 |
| `refresh` | `match` 表示跟随桌面当前刷新率，也可以填写具体数值 |
| `enabled` | 为 `false` 时该规则不参与匹配 |

需要的分辨率应当提前在系统或显卡控制面板中存在，ResMatch 不创建自定义分辨率。

## 运行时生成的文件

| 文件 | 位置 | 内容 |
|---|---|---|
| `config.toml` | `%APPDATA%\ResMatch\` | 规则与设置 |
| `state.json` | `%APPDATA%\ResMatch\` | 待恢复的桌面分辨率记录 |
| `resmatch-日期.log` | `%APPDATA%\ResMatch\logs\` | 日志，保留最近 7 天 |
| `resmatch.lock` | `%APPDATA%\ResMatch\` | 单实例锁文件 |

## 构建

### 环境

- Rust 稳定版工具链
- Windows 10 1809 及以上
- 构建图形界面程序需要 Visual Studio Build Tools，并勾选“使用 C++ 的桌面开发”工作负载

### 构建

```powershell
cargo build --release -p resmatch-gui
```

首次运行后，在主窗口中点击“添加规则”，从正在运行的进程中点选目标程序，再点选目标分辨率即可。

生成的程序位于 `target\release\resmatch.exe`。

图形界面程序必须在 Windows 上构建。界面框架在 Windows 上使用 DirectX 11，构建时要用 Windows 自带的 `fxc.exe` 预编译着色器，这个工具只能在 Windows 上运行。

已经取得着色器文件后，也可以在 macOS 上交叉编译，做法见 [构建说明](./docs/构建说明.md)。

### 运行测试

```powershell
cargo test --workspace
```

## 文档

- [产品需求文档](./docs/PRD.md)
- [开发方案](./docs/开发方案.md)
- [构建说明](./docs/构建说明.md)

## 已知限制

- 第一版只操作主显示器，多显示器下不跟随目标程序所在的显示器。
- 桌面分辨率降低后，桌面图标和窗口的位置可能变化。这是系统行为，ResMatch 不处理。
- 图形界面程序中添加规则时，刷新率固定为跟随桌面。需要指定数值时，请直接修改配置文件中的 `refresh` 字段。
- 不支持 macOS 与 Linux，不修改游戏内的设置，也不修改显卡的缩放设置。

---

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
  - Display settings are never written to the registry, so the original values return after a reboot.
- **No change when the resolution already matches**: if the desktop resolution already equals the target resolution, the utility makes no change, and it leaves the desktop alone after the program exits.
- **Primary monitor only**, with no dependence on the GPU vendor, no administrator privileges, and no network access.
- **Logging**: records detected target processes, successful and failed switches, successful and failed restores, and the self-healing performed at startup. Logs are written to one file per day, and the most recent 7 days are kept.

### Desktop application `resmatch`

- **Main window**: shows the current state (monitoring, switched, or paused), the current desktop resolution and refresh rate, the matched rule, the rule list, and recent log entries.
- **Rule management**: rules are added by picking a running process and a resolution supported by the monitor. Each rule can be enabled, disabled, and deleted.
- **System tray**: the icon uses three colors for monitoring, switched, and paused. The menu offers showing the main window, pausing or resuming, restoring the resolution immediately, and quitting.
- **Background operation**: closing the main window keeps the program running. The program exits only through the tray menu item Quit.
- **Global hotkey**: Ctrl+Alt+R restores the resolution and pauses monitoring.
- **Start at login**: off by default. It is turned on in the main window.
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
- **Display settings are never written to the registry.** The system calls are made without the flag that writes to the registry, which is why the original resolution returns after a reboot.
- **A failed restore leads to the paused state**, and the restore record is kept, so the utility does not retry on every cycle. The restore is attempted again at the next startup.
- **Refresh rate matching allows a tolerance of 1 Hz**, which covers systems that report 60 Hz as 59 Hz.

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
autostart = false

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

## Known limitations

- The first version operates on the primary monitor only. On a multi-monitor setup it does not follow the monitor that holds the target program.
- After the desktop resolution is lowered, desktop icons and windows may move. This is system behavior, and ResMatch does not handle it.
- When a rule is added in the desktop application, the refresh rate is fixed to follow the desktop. To specify a value, edit the `refresh` field in the configuration file directly.
- macOS and Linux are not supported. ResMatch does not change in-game settings or the scaling settings of the GPU.
