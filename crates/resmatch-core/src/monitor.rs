//! 状态机：根据进程检测结果决定下一步动作。
//!
//! 本模块是纯逻辑，不进行任何系统调用。调用方每个检测周期调用一次 [`Monitor::tick`]，
//! 取得动作后执行相应的系统操作，再用 [`Monitor::on_apply`] 或 [`Monitor::on_restore`]
//! 把结果反馈回来。
//!
//! ```text
//! Idle（监听中）
//!   │ 检测到目标进程
//!   │   ├─ 桌面已是目标分辨率 → 保持 Idle，不做改动
//!   │   └─ 需要切换 → 记录原显示模式 → 切换 → Applied
//!   ▼
//! Applied（已切换）
//!   │ 目标进程连续两次检查都不存在 → 恢复 → Idle
//!   │ 用户选择暂停 → 恢复 → Paused
//!   ▼
//! Paused（已暂停）
//!   │ 用户选择继续 → Idle
//! ```

/// 监听状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 监听中：尚未切换桌面分辨率
    Idle,
    /// 已切换：桌面分辨率已被本工具改为目标值，退出时需要恢复
    Applied,
    /// 已暂停：不检测、不切换
    Paused,
}

/// 状态机要求调用方执行的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 检测到目标进程，需要切换到规则指定的显示模式
    Apply,
    /// 需要把桌面恢复为切换前记录的显示模式
    Restore,
}

/// 一次切换动作的执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// 切换成功
    Applied,
    /// 桌面已经处于目标显示模式，没有做任何改动
    AlreadyTarget,
    /// 桌面已经是目标显示模式，但系统持久桌面模式未能同步，需要稍后重试
    TargetUnsynced,
    /// 切换失败（目标模式不可用或系统接口报错）
    Failed,
}

/// 一次恢复动作的执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// 恢复成功
    Restored,
    /// 恢复失败
    Failed,
}

/// 判定目标进程退出所需的连续未检测到的次数（PRD FR-07：连续两次检查，约 3 秒）。
pub const EXIT_CONFIRM_TICKS: u8 = 2;

/// 监听状态机。
///
/// 三个字段之间的约定：
///
/// - `untouched`：目标进程正在运行，但桌面没有被本工具改动（已是目标分辨率，或切换失败）。
///   进程运行期间不再重试，进程退出后也不做恢复。
/// - `restore_owed`：桌面仍处于切换后的状态，尚未恢复。它与状态文件中的
///   `restore_pending` 含义相同，两者应始终保持一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    state: State,
    /// 目标进程连续未检测到的次数
    miss_count: u8,
    untouched: bool,
    restore_owed: bool,
    /// 桌面已是目标模式，但系统持久桌面模式尚未同步，需要重试
    sync_pending: bool,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    /// 创建一个处于监听中状态的状态机。
    pub fn new() -> Self {
        Monitor {
            state: State::Idle,
            miss_count: 0,
            untouched: false,
            restore_owed: false,
            sync_pending: false,
        }
    }

    /// 当前状态。
    pub fn state(&self) -> State {
        self.state
    }

    /// 桌面是否仍处于切换后的状态（尚未恢复）。
    pub fn restore_owed(&self) -> bool {
        self.restore_owed
    }

    /// 系统持久桌面模式是否仍待同步。
    pub fn sync_pending(&self) -> bool {
        self.sync_pending
    }

    /// 推进一个检测周期，返回需要执行的动作。
    ///
    /// `process_present` 表示本周期是否检测到规则表中的目标进程。
    pub fn tick(&mut self, process_present: bool) -> Option<Action> {
        match self.state {
            State::Idle => {
                if self.restore_owed {
                    // 欠一次恢复：只在目标进程已经退出时恢复，不再下发新的切换
                    return (!process_present).then_some(Action::Restore);
                }
                if process_present {
                    return (!self.untouched).then_some(Action::Apply);
                }
                self.untouched = false;
                None
            }
            State::Applied => {
                if process_present {
                    self.miss_count = 0;
                    return None;
                }
                self.miss_count += 1;
                if self.miss_count < EXIT_CONFIRM_TICKS {
                    return None;
                }
                self.state = State::Idle;
                self.miss_count = 0;
                self.restore_owed = true;
                Some(Action::Restore)
            }
            State::Paused => None,
        }
    }

    /// 反馈一次切换动作的执行结果。
    pub fn on_apply(&mut self, outcome: ApplyOutcome) {
        match outcome {
            ApplyOutcome::Applied => {
                self.state = State::Applied;
                self.miss_count = 0;
                self.restore_owed = true;
            }
            ApplyOutcome::AlreadyTarget | ApplyOutcome::Failed => {
                // 目标进程运行期间不再重复尝试
                self.untouched = true;
                self.sync_pending = false;
            }
            ApplyOutcome::TargetUnsynced => {
                // 桌面无需切换，但持久桌面模式仍需在后续周期重试同步
                self.untouched = true;
                self.sync_pending = true;
            }
        }
    }

    /// 反馈一次恢复动作的执行结果。
    ///
    /// 恢复失败时进入暂停状态并保留未完成的恢复记录，等待用户处理，
    /// 避免每个周期都重复尝试并刷屏。
    pub fn on_restore(&mut self, outcome: RestoreOutcome) {
        match outcome {
            RestoreOutcome::Restored => self.restore_owed = false,
            RestoreOutcome::Failed => {
                self.state = State::Paused;
                self.miss_count = 0;
            }
        }
    }

    /// 持久桌面模式已同步完成。
    pub fn clear_sync_pending(&mut self) {
        self.sync_pending = false;
    }

    /// 用户选择暂停。如果桌面已被切换，返回 [`Action::Restore`]，要求调用方先恢复再暂停。
    pub fn pause(&mut self) -> Option<Action> {
        let needs_restore = self.state == State::Applied || self.restore_owed;
        self.state = State::Paused;
        self.miss_count = 0;
        needs_restore.then_some(Action::Restore)
    }

    /// 用户选择继续，回到监听中状态。
    pub fn resume(&mut self) {
        if self.state == State::Paused {
            self.state = State::Idle;
            self.miss_count = 0;
            self.untouched = false;
        }
    }

    /// 工具退出时调用。如果桌面已被切换，返回 [`Action::Restore`]，要求调用方先恢复再退出。
    pub fn shutdown(&mut self) -> Option<Action> {
        let needs_restore = self.state == State::Applied || self.restore_owed;
        needs_restore.then_some(Action::Restore)
    }

    /// 标记桌面仍处于切换后的状态，等待恢复。
    ///
    /// 用于工具启动时发现状态文件中留有未完成的恢复记录的情况。
    /// 之后恢复失败会进入暂停状态，恢复成功则清除标记。
    pub fn mark_restore_pending(&mut self) {
        self.restore_owed = true;
    }

    /// 接管一个已经切换的桌面。
    ///
    /// 用于工具启动时发现上次切换尚未恢复、且目标进程仍在运行的情况：
    /// 此时直接进入已切换状态，目标进程退出后再执行恢复。
    pub fn adopt_applied(&mut self) {
        self.state = State::Applied;
        self.miss_count = 0;
        self.untouched = false;
        self.restore_owed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, ApplyOutcome, Monitor, RestoreOutcome, State};

    /// 启动一个空闲状态的状态机，并模拟切换成功
    fn applied() -> Monitor {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.tick(true), Some(Action::Apply));
        monitor.on_apply(ApplyOutcome::Applied);
        assert_eq!(monitor.state(), State::Applied);
        monitor
    }

    #[test]
    fn 空闲时未检测到进程不产生动作() {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.state(), State::Idle);
    }

    #[test]
    fn 检测到进程时下发切换() {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.tick(true), Some(Action::Apply));
        // 结果反馈之前仍处于监听中
        assert_eq!(monitor.state(), State::Idle);
    }

    #[test]
    fn 切换成功后进入已切换状态() {
        let monitor = applied();
        assert_eq!(monitor.state(), State::Applied);
        assert!(monitor.restore_owed());
    }

    #[test]
    fn 桌面已是目标分辨率时保持监听且退出后不恢复() {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.tick(true), Some(Action::Apply));
        monitor.on_apply(ApplyOutcome::AlreadyTarget);
        assert_eq!(monitor.state(), State::Idle);
        // 运行期间不重复下发切换
        assert_eq!(monitor.tick(true), None);
        assert_eq!(monitor.tick(true), None);
        // 退出后不恢复
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.shutdown(), None);
    }

    #[test]
    fn 桌面已是目标模式但未同步时保留待同步标记() {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.tick(true), Some(Action::Apply));
        monitor.on_apply(ApplyOutcome::TargetUnsynced);
        assert_eq!(monitor.state(), State::Idle);
        assert!(monitor.sync_pending());
        // 运行期间不重复下发切换
        assert_eq!(monitor.tick(true), None);
        monitor.clear_sync_pending();
        assert!(!monitor.sync_pending());
    }

    #[test]
    fn 切换失败后运行期间不重试() {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.tick(true), Some(Action::Apply));
        monitor.on_apply(ApplyOutcome::Failed);
        assert_eq!(monitor.state(), State::Idle);
        assert_eq!(monitor.tick(true), None);
        assert_eq!(monitor.shutdown(), None);
    }

    #[test]
    fn 切换失败后进程退出再运行时重新尝试() {
        let mut monitor = Monitor::new();
        monitor.tick(true);
        monitor.on_apply(ApplyOutcome::Failed);
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.tick(true), Some(Action::Apply));
    }

    #[test]
    fn 进程短暂消失不触发恢复() {
        let mut monitor = applied();
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.state(), State::Applied);
        // 重新出现后计数清零
        assert_eq!(monitor.tick(true), None);
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.state(), State::Applied);
    }

    #[test]
    fn 进程连续两次未检测到才恢复() {
        let mut monitor = applied();
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.tick(false), Some(Action::Restore));
        assert_eq!(monitor.state(), State::Idle);
        assert!(monitor.restore_owed());
        monitor.on_restore(RestoreOutcome::Restored);
        assert!(!monitor.restore_owed());
    }

    #[test]
    fn 恢复失败后进入暂停并保留恢复记录() {
        let mut monitor = applied();
        monitor.tick(false);
        assert_eq!(monitor.tick(false), Some(Action::Restore));
        monitor.on_restore(RestoreOutcome::Failed);
        assert_eq!(monitor.state(), State::Paused);
        assert!(monitor.restore_owed());
        // 暂停期间不产生任何动作
        assert_eq!(monitor.tick(false), None);
    }

    #[test]
    fn 恢复失败后继续时重试恢复() {
        let mut monitor = applied();
        monitor.tick(false);
        monitor.tick(false);
        monitor.on_restore(RestoreOutcome::Failed);
        monitor.resume();
        assert_eq!(monitor.state(), State::Idle);
        assert_eq!(monitor.tick(false), Some(Action::Restore));
        monitor.on_restore(RestoreOutcome::Restored);
        assert!(!monitor.restore_owed());
        assert_eq!(monitor.tick(false), None);
    }

    #[test]
    fn 欠恢复且目标进程运行时不下发切换() {
        let mut monitor = applied();
        monitor.tick(false);
        monitor.tick(false);
        monitor.on_restore(RestoreOutcome::Failed);
        monitor.resume();
        assert_eq!(monitor.tick(true), None);
    }

    #[test]
    fn 已切换状态下暂停时先恢复() {
        let mut monitor = applied();
        assert_eq!(monitor.pause(), Some(Action::Restore));
        assert_eq!(monitor.state(), State::Paused);
        monitor.on_restore(RestoreOutcome::Restored);
        assert!(!monitor.restore_owed());
        assert_eq!(monitor.shutdown(), None);
    }

    #[test]
    fn 已切换状态下暂停但恢复失败时保留恢复记录() {
        let mut monitor = applied();
        assert_eq!(monitor.pause(), Some(Action::Restore));
        monitor.on_restore(RestoreOutcome::Failed);
        assert_eq!(monitor.state(), State::Paused);
        assert!(monitor.restore_owed());
    }

    #[test]
    fn 监听状态下暂停不需要恢复且继续后回到监听() {
        let mut monitor = Monitor::new();
        assert_eq!(monitor.pause(), None);
        assert_eq!(monitor.state(), State::Paused);
        monitor.resume();
        assert_eq!(monitor.state(), State::Idle);
        assert_eq!(monitor.tick(true), Some(Action::Apply));
    }

    #[test]
    fn 已切换状态下退出时需要恢复() {
        let mut monitor = applied();
        assert_eq!(monitor.shutdown(), Some(Action::Restore));
    }

    #[test]
    fn 接管已切换的桌面后进程退出时恢复() {
        let mut monitor = Monitor::new();
        monitor.adopt_applied();
        assert_eq!(monitor.state(), State::Applied);
        assert_eq!(monitor.tick(true), None);
        assert_eq!(monitor.tick(false), None);
        assert_eq!(monitor.tick(false), Some(Action::Restore));
    }
}
