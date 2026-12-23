//! ResMatch 核心逻辑。
//!
//! 模块划分：
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`display`] | 读取当前显示模式、枚举可用模式、验证、切换与恢复 |
//! | [`process`] | 按名称检测进程是否存在 |
//! | [`rules`] | 规则的数据结构、配置文件的读写与校验 |
//! | [`monitor`] | 状态机，根据进程检测结果决定下一步动作 |
//! | [`persist`] | 读写状态文件，并提供应用数据目录的位置 |
//! | [`instance`] | 单实例运行 |
//! | [`ops`] | 组合上述模块，完成切换、恢复与启动自愈的完整流程 |
//! | [`log`] | 需要记录的事件及其统一文案，以及日志文件输出 |
//!
//! 状态机（[`monitor`]）与规则（[`rules`]）不进行任何系统调用，可以用单元测试覆盖。
//! 系统调用集中在 [`display`] 与 [`process`] 两个模块。

pub mod display;
pub mod instance;
pub mod log;
pub mod monitor;
pub mod ops;
pub mod persist;
pub mod process;
pub mod rules;
