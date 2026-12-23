# AGENTS.md

本文件面向在本仓库中工作的 AI 编码助手与自动化代理，说明项目的结构、常用命令与必须遵守的约定。人类贡献者也可以把这里的内容当作快速上手指南。

## 项目概述

ResMatch 是一个 Windows 工具：在目标程序运行期间，把桌面分辨率切换为该程序的分辨率；程序退出后，桌面自动恢复为原来的分辨率与刷新率。用途是解决游戏“全屏”模式与桌面分辨率不一致时，Alt+Tab 偶发无法切回游戏的问题。

更多背景见 `docs/PRD.md`（产品需求）与 `docs/开发方案.md`（开发方案）。这两份文档写于命令行原型阶段，其中与 `resmatch-cli` 相关的内容已经过时：命令行程序已被删除，当前只剩图形界面程序。

## 仓库结构

```
ResMatch/
├── Cargo.toml              # workspace 配置与依赖版本
├── crates/
│   ├── resmatch-core/      # 核心逻辑，不依赖任何界面框架
│   └── resmatch-gui/       # 图形界面程序（gpui），可执行文件名 resmatch
├── docs/                   # PRD、开发方案、构建说明
└── tools/                  # 交叉编译辅助脚本
```

### `resmatch-core` 的模块

| 模块 | 职责 |
|---|---|
| `monitor.rs` | 状态机。纯逻辑，不进行任何系统调用 |
| `rules.rs` | 规则的数据结构、校验、配置文件读写 |
| `persist.rs` | 应用数据目录与状态文件（“已切换、尚未恢复”的记录） |
| `display.rs` | 显示模式的读取、枚举、验证、切换与恢复。系统调用全部集中在此 |
| `process.rs` | 进程检测。系统调用全部集中在此 |
| `ops.rs` | 组合上述模块，实现切换、恢复、启动自愈的完整流程 |
| `log.rs` | 日志事件、按天写入的日志文件、内存中的最近日志 |
| `instance.rs` | 单实例锁 |

## 常用命令

```bash
# 单元测试（在 macOS 上即可运行）
cargo test -p resmatch-core

# 针对Windows 目标的编译检查（不需要着色器文件）
RC=tools/llvm-rc cargo xwin check --target x86_64-pc-windows-msvc --workspace

# 交叉编译 Windows 程序（需要着色器文件，见下文）
tools/build-windows.sh

# 代码格式化
cargo fmt --all
```

注意：`cargo test --workspace` 在 macOS 上会失败，因为 gpui 在 macOS 上编译需要完整版 Xcode（Metal 着色器工具）。在没有 Xcode 的机器上，测试只运行 `-p resmatch-core`。

## 必须遵守的约定

1. **注释、Docstring、提交信息一律使用中文**，专业术语除外。
2. **直接依赖用 `=` 精确锁定版本**，并提交 `Cargo.lock`。升级依赖（尤其是 gpui）前必须重新验证编译与测试。
3. **状态机与规则不进行系统调用。** 涉及 Win32 API 的新代码放在 `display.rs` 或 `process.rs`，保持其余模块可以用单元测试覆盖。
4. **状态文件的写入必须在切换显示模式之前完成。** 这是“桌面已切换但无恢复记录”不会出现的保证，改动 `ops.rs` 时不得破坏这一顺序。
5. **显示设置的切换与恢复必须同步写入注册表。** 调用 `ChangeDisplaySettingsExW` 时使用 `CDS_UPDATEREGISTRY` 标志，使系统持久桌面模式始终与当前显示模式一致（避免独占全屏程序 Alt+Tab 时恢复成旧分辨率）。恢复原模式、暂停、退出程序与启动自愈都必须把原模式写回；异常断电后依赖开机自动启动或下次启动的自愈兜底。
6. **不为复用或抽象而引入 trait 与继承**；优先使用模块和函数。只有当实体拥有需要保持在一起的状态与行为时才使用结构体方法。
7. **用户可见的日志与界面文案使用中文。** 新增日志事件时在 `log.rs` 的 `Event` 枚举中补充，不要在各处直接拼写文案。
8. **提交前运行 `cargo fmt --all`**，并确认没有新的编译警告。

## 构建与平台限制

- 图形界面程序的目标平台是 Windows；`resmatch-core` 同时要在 macOS 上编译以便运行单元测试，非 Windows 平台的系统调用返回 `UnsupportedPlatform`。
- GPUI 在 Windows 上构建时必须用 `fxc.exe` 预编译 16 个着色器文件，该工具只能在 Windows 上运行。因此**可用的 `resmatch.exe` 只能在 Windows 上构建**；在 macOS 上交叉编译需要先取得 `.cso` 着色器文件，做法见 `docs/构建说明.md`。
- 交叉编译时的资源编译器由 `tools/llvm-rc` 提供（包装 Zig 内置的资源编译器）。`embed-resource` 用 `-V /?` 探测编译器类型，修改该脚本时必须保持这一行为。
- 修改 gpui 相关构建配置后，可能需要 `cargo clean -p gpui --release --target x86_64-pc-windows-msvc` 才会让构建脚本重新执行。

## Git 工作流

- 提交信息使用中文，概述改动内容与原因。
- 推送目标是 `origin/main`（github.com/homjson/ResMatch，私有仓库）。
- `.gitignore` 排除了 `target/` 与 `.workbuddy/`，不要把构建产物或本地工作记录提交进仓库。
