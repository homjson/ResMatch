//! 完整流程：组合状态机、显示模式、进程检测与状态文件，完成切换、恢复与启动自愈。
//!
//! 本模块负责决定各步骤的先后顺序，并输出事件日志：
//!
//! - **切换**：先写入状态文件，再切换显示模式。写入失败时不切换；切换失败时把状态文件改回。
//!   这样不会出现“桌面已经切换，但没有留下恢复记录”的情况。
//! - **恢复**：先恢复显示模式，成功后再更新状态文件。恢复失败时状态文件保持待恢复状态，
//!   下次启动工具时可以再次尝试。

use std::collections::VecDeque;
use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant};

use log::{error, info, warn};

use crate::display::{Display, DisplayError, DisplayMode};
use crate::log::{Event, emit};
use crate::monitor::{Action, ApplyOutcome, Monitor, RestoreOutcome, State};
use crate::persist::{self, LoadedState, StateError, StateFile};
use crate::process::ProcessTable;
use crate::rules::{Rule, RuleSet};

/// 切换或恢复流程失败的原因。
#[derive(Debug)]
pub enum OpsError {
    /// 显示模式操作失败
    Display(DisplayError),
    /// 状态文件读写失败
    State(StateError),
}

impl fmt::Display for OpsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpsError::Display(err) => write!(f, "{err}"),
            OpsError::State(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for OpsError {}

impl From<DisplayError> for OpsError {
    fn from(err: DisplayError) -> Self {
        OpsError::Display(err)
    }
}

impl From<StateError> for OpsError {
    fn from(err: StateError) -> Self {
        OpsError::State(err)
    }
}

/// 需要对显示模式执行的纠正。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Correction {
    /// 桌面已是目标模式，只需把系统持久桌面模式同步为一致
    SyncPersistent,
    /// 桌面显示模式被改动，需要重新切换
    Reswitch,
}

/// 判断目标进程运行期间是否需要纠正显示模式。
///
/// `persistent` 为系统持久化的桌面模式；读取失败或不支持时传入 `None`，此时只看当前模式。
fn correction_needed(
    rule: &Rule,
    current: &DisplayMode,
    persistent: Option<&DisplayMode>,
) -> Option<Correction> {
    let current_ok = rule.matches_mode(current);
    let persistent_ok = persistent.map_or(true, |mode| rule.matches_mode(mode));
    if current_ok && persistent_ok {
        None
    } else if current_ok {
        Some(Correction::SyncPersistent)
    } else {
        Some(Correction::Reswitch)
    }
}

/// 一次显示模式查询的快照，供同一周期内的纠正流程复用，避免重复读取系统调用。
struct DisplaySnapshot {
    display: Display,
    current: DisplayMode,
    /// 系统持久化的桌面模式；读取失败或不支持时为 `None`，此时只看当前模式。
    persistent: Option<DisplayMode>,
}

impl DisplaySnapshot {
    /// 读取主显示器快照；无法读取当前显示模式时返回 `Err`。
    fn read() -> Result<Self, ()> {
        let display = Display::primary().map_err(|_| ())?;
        let current = display.current_mode().map_err(|_| ())?;
        let persistent = display.persistent_mode().ok();
        Ok(Self {
            display,
            current,
            persistent,
        })
    }

    /// 按规则判断这份快照需要的纠正；完全一致时返回 `None`。
    fn correction(&self, rule: &Rule) -> Option<Correction> {
        correction_needed(rule, &self.current, self.persistent.as_ref())
    }
}

/// 切换到规则指定的显示模式。
///
/// 桌面已经处于目标显示模式时不做切换；若此时系统持久桌面模式与目标不一致，
/// 会同步一次，确保独占全屏程序 Alt+Tab 时不会恢复到旧分辨率。
pub fn apply(display: &Display, rule: &Rule, state_path: &Path) -> Result<ApplyOutcome, OpsError> {
    let current = display.current_mode()?;
    let persistent = display.persistent_mode().ok();
    if rule.matches_mode(&current) {
        if correction_needed(rule, &current, persistent.as_ref()).is_some() {
            match display.apply(&current) {
                Ok(_) => emit(Event::PersistentSynced {
                    process: &rule.process,
                    mode: current,
                }),
                Err(err) => {
                    warn!("同步系统桌面显示模式失败，稍后重试：{err}");
                    return Ok(ApplyOutcome::TargetUnsynced);
                }
            }
        }
        emit(Event::AlreadyTarget {
            process: &rule.process,
            mode: current,
        });
        return Ok(ApplyOutcome::AlreadyTarget);
    }

    let refresh = rule.target_refresh(current.refresh);
    let target = display.find_mode(rule.width, rule.height, refresh)?;
    let state = StateFile {
        restore_pending: true,
        device: display.device_name().to_string(),
        original: current.into(),
        process: rule.process.clone(),
    };

    // 先记录，再切换
    persist::mark_applied(state_path, &state)?;
    match display.apply(&target) {
        Ok(actual) => {
            emit(Event::Switched {
                process: &rule.process,
                from: current,
                to: actual,
            });
            Ok(ApplyOutcome::Applied)
        }
        Err(err) => {
            // 切换没有成功，撤销刚才写入的待恢复记录
            if let Err(state_err) = persist::mark_restored(state_path) {
                warn!("切换失败后更新状态文件也失败：{state_err}");
            }
            emit(Event::SwitchFailed {
                process: &rule.process,
                reason: &err.to_string(),
            });
            Ok(ApplyOutcome::Failed)
        }
    }
}

/// 按状态文件中的记录把桌面恢复为切换前的显示模式。
///
/// 没有待恢复的记录时不做任何改动。
pub fn restore(state_path: &Path) -> Result<(), OpsError> {
    let LoadedState::Pending(state) = persist::load(state_path)? else {
        return Ok(());
    };
    restore_mode(&state)?;
    persist::mark_restored(state_path)?;
    Ok(())
}

/// 按给定的记录把桌面恢复为切换前的显示模式，不改动状态文件。
fn restore_mode(state: &StateFile) -> Result<(), OpsError> {
    let display = Display::by_device_name(&state.device);
    let original = DisplayMode {
        width: state.original.width,
        height: state.original.height,
        refresh: state.original.refresh,
    };

    // 原刷新率已经不可用时（例如显示器被更换），退而选用同一分辨率下可用的显示模式
    let target = match display.find_mode(original.width, original.height, original.refresh) {
        Ok(mode) => mode,
        Err(DisplayError::ModeUnavailable(_)) => {
            let fallback = display.find_mode(original.width, original.height, 0)?;
            warn!(
                "原刷新率 {} 已不可用，改用 {}",
                original.refresh, fallback.refresh
            );
            fallback
        }
        Err(err) => return Err(err.into()),
    };

    match display.apply(&target) {
        Ok(actual) => {
            emit(Event::Restored { mode: actual });
            Ok(())
        }
        Err(err) => {
            emit(Event::RestoreFailed {
                reason: &err.to_string(),
            });
            Err(err.into())
        }
    }
}

/// 一次自动纠正的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CorrectionResult {
    /// 显示模式已符合规则，无需纠正
    NotNeeded,
    /// 需要纠正，但处于退避、暂停或目标进程已退出，本次未处理
    Deferred,
    /// 已完成切换或同步
    Done,
}

/// 自动纠正的限频窗口，单位为秒。
const SWITCH_WINDOW: Duration = Duration::from_secs(10);

/// 限频窗口内允许的最大切换次数，超过后暂停自动纠正。
const MAX_SWITCHES: usize = 3;

/// 失败退避的最长时间。
const MAX_BACKOFF: Duration = Duration::from_secs(10);

/// 自动纠正显示模式的节流状态。
///
/// 目标进程运行期间，显示模式可能被游戏或用户反复改动。这里记录两件事：
/// 失败后的退避时间（避免每个周期都失败、刷屏），以及短时间内的切换次数
/// （避免与游戏来回切换分辨率）。时间由调用方传入，便于单元测试。
#[derive(Debug)]
pub struct Enforcement {
    /// 连续失败的次数，为 0 表示没有失败
    failures: u32,
    /// 失败后的退避截止时间
    backoff_until: Option<Instant>,
    /// 限频窗口内的切换时间
    switches: VecDeque<Instant>,
    /// 因切换过于频繁而暂停自动纠正
    suspended: bool,
}

impl Default for Enforcement {
    fn default() -> Self {
        Self::new()
    }
}

impl Enforcement {
    /// 创建一个没有失败、没有切换记录的节流状态。
    pub fn new() -> Self {
        Enforcement {
            failures: 0,
            backoff_until: None,
            switches: VecDeque::new(),
            suspended: false,
        }
    }

    /// 当前是否允许执行纠正（没有处于失败退避中）。
    fn ready(&self, now: Instant) -> bool {
        self.backoff_until.is_none_or(|until| now >= until)
    }

    /// 因切换过于频繁而暂停自动纠正。
    pub fn suspended(&self) -> bool {
        self.suspended
    }

    /// 记录一次失败并进入退避。返回 `true` 表示这是一串连续失败中的第一次，需要记录日志。
    fn record_failure(&mut self, now: Instant) -> bool {
        self.failures = self.failures.saturating_add(1);
        let step = 1u32 << self.failures.saturating_sub(1).min(3);
        let backoff = Duration::from_secs(2).saturating_mul(step).min(MAX_BACKOFF);
        self.backoff_until = Some(now + backoff);
        self.failures == 1
    }

    /// 丢弃已经超出限频窗口的切换记录。
    fn prune(&mut self, now: Instant) {
        while self
            .switches
            .front()
            .is_some_and(|time| now.saturating_duration_since(*time) > SWITCH_WINDOW)
        {
            self.switches.pop_front();
        }
    }

    /// 记录一次成功的切换。返回 `true` 表示因为切换过于频繁，刚刚进入暂停。
    fn record_switch(&mut self, now: Instant) -> bool {
        self.failures = 0;
        self.backoff_until = None;
        self.switches.push_back(now);
        self.prune(now);
        if self.switches.len() > MAX_SWITCHES {
            self.suspended = true;
        }
        self.suspended && self.switches.len() == MAX_SWITCHES + 1
    }

    /// 显示模式已符合规则时调用：清除失败退避；限频窗口内的切换记录继续保留，
    /// 窗口内不再有切换记录时才解除暂停。
    pub fn settle(&mut self, now: Instant) {
        self.failures = 0;
        self.backoff_until = None;
        self.prune(now);
        if self.switches.is_empty() {
            self.suspended = false;
        }
    }

    /// 清空失败、退避、切换记录与暂停状态。
    pub fn reset(&mut self) {
        self.failures = 0;
        self.backoff_until = None;
        self.switches.clear();
        self.suspended = false;
    }
}

/// 目标进程运行期间纠正被外部改动的显示模式，并把系统持久桌面模式同步为目标值。
///
/// 重新切换不改写状态文件，因此最初记录的恢复目标保持不变。
fn reapply(
    snapshot: &DisplaySnapshot,
    rule: &Rule,
    processes: &ProcessTable,
    state_path: &Path,
    enforcement: &mut Enforcement,
    now: Instant,
) -> CorrectionResult {
    let Some(correction) = snapshot.correction(rule) else {
        // 显示模式已符合规则：清除失败退避；限频暂停要等窗口内的切换记录过期后才解除
        enforcement.settle(now);
        return CorrectionResult::NotNeeded;
    };
    if enforcement.suspended() || !enforcement.ready(now) {
        return CorrectionResult::Deferred;
    }
    // 目标进程刚刚退出时不再切换，交给检测周期执行恢复
    if !processes.contains(&rule.process) {
        return CorrectionResult::Deferred;
    }
    // 刷新率以最初记录的桌面刷新率为准，与首次切换保持一致
    let refresh = match persist::load(state_path) {
        Ok(LoadedState::Pending(state)) => rule.target_refresh(state.original.refresh),
        _ => rule.target_refresh(snapshot.current.refresh),
    };
    let target = match snapshot.display.find_mode(rule.width, rule.height, refresh) {
        Ok(mode) => mode,
        Err(err) => {
            if enforcement.record_failure(now) {
                warn!("找不到可切换的目标显示模式，自动纠正稍后重试：{err}");
            }
            return CorrectionResult::Deferred;
        }
    };
    match snapshot.display.apply(&target) {
        Ok(actual) => {
            if correction == Correction::SyncPersistent {
                emit(Event::PersistentSynced {
                    process: &rule.process,
                    mode: actual,
                });
            } else {
                emit(Event::Reapplied {
                    process: &rule.process,
                    from: snapshot.current,
                    to: actual,
                });
            }
            if enforcement.record_switch(now) {
                error!(
                    "显示模式在短时间内被反复改动，已暂停自动纠正；显示模式恢复为目标值或目标进程退出后会自动恢复。如需调整分辨率请先暂停监听"
                );
            }
            CorrectionResult::Done
        }
        Err(err) => {
            if enforcement.record_failure(now) {
                warn!("重新切换显示模式失败，稍后自动重试：{err}");
            }
            CorrectionResult::Deferred
        }
    }
}

/// 高频巡检：已切换（或持久模式待同步）状态下，若显示模式与规则目标不一致，
/// 在限频与退避允许时执行纠正。
///
/// 显示模式只读取一次；只有确实需要纠正且限频状态允许时，才会采集进程列表，
/// 避免暂停或退避期间以巡检频率反复枚举进程。
/// 返回是否完成了切换或同步。
pub fn enforce_applied(
    monitor: &mut Monitor,
    rule: &Rule,
    state_path: &Path,
    enforcement: &mut Enforcement,
    now: Instant,
) -> bool {
    if monitor.state() != State::Applied && !monitor.sync_pending() {
        return false;
    }
    let Ok(snapshot) = DisplaySnapshot::read() else {
        return false;
    };
    match snapshot.correction(rule) {
        None => {
            // 显示模式已符合规则：清除失败退避；限频暂停要等窗口内的切换记录过期后才解除
            enforcement.settle(now);
            monitor.clear_sync_pending();
            false
        }
        Some(_) => {
            // 暂停或退避中：不执行纠正，也不采集进程列表
            if enforcement.suspended() || !enforcement.ready(now) {
                return false;
            }
            let Ok(processes) = ProcessTable::capture() else {
                return false;
            };
            matches!(
                reapply(&snapshot, rule, &processes, state_path, enforcement, now),
                CorrectionResult::Done
            )
        }
    }
}

/// 推进一个检测周期：根据规则命中情况驱动状态机，并执行状态机要求的动作。
pub fn run_cycle(
    monitor: &mut Monitor,
    rules: &RuleSet,
    processes: &ProcessTable,
    state_path: &Path,
    enforcement: &mut Enforcement,
) {
    let matched = rules.first_match(processes);
    match monitor.tick(matched.is_some()) {
        Some(Action::Apply) => {
            // 新一轮切换：清空上一轮留下的限频与退避状态
            enforcement.reset();
            let rule = matched.expect("只有规则命中时才会要求切换");
            emit(Event::TargetDetected {
                process: &rule.process,
            });
            let outcome = match Display::primary()
                .map_err(OpsError::Display)
                .and_then(|display| apply(&display, rule, state_path))
            {
                Ok(outcome) => outcome,
                Err(err) => {
                    emit(Event::SwitchFailed {
                        process: &rule.process,
                        reason: &err.to_string(),
                    });
                    ApplyOutcome::Failed
                }
            };
            monitor.on_apply(outcome);
        }
        Some(Action::Restore) => {
            enforcement.reset();
            let outcome = restore(state_path)
                .map(|()| RestoreOutcome::Restored)
                .unwrap_or(RestoreOutcome::Failed);
            monitor.on_restore(outcome);
        }
        None => {
            // 已切换（或持久模式待同步）且目标进程仍在运行：显示模式可能被外部改回
            // 默认值（例如游戏全屏切换到桌面），按限频规则纠正
            if monitor.sync_pending() && matched.is_none() {
                monitor.clear_sync_pending();
            }
            if (monitor.state() == State::Applied || monitor.sync_pending())
                && let Some(rule) = matched
                && let Ok(snapshot) = DisplaySnapshot::read()
            {
                if reapply(
                    &snapshot,
                    rule,
                    processes,
                    state_path,
                    enforcement,
                    Instant::now(),
                ) == CorrectionResult::NotNeeded
                {
                    monitor.clear_sync_pending();
                }
            }
        }
    }
}

/// 启动自愈：检查上次是否留有未完成的恢复，并立即处理。
///
/// - 没有待恢复的记录：不做任何改动。
/// - 有记录且目标进程仍在运行：桌面此时应处于目标分辨率，接管为已切换状态，等目标进程退出后再恢复。
/// - 有记录且目标进程没有运行：立即恢复桌面；恢复失败时进入暂停状态，并保留记录等待下次启动重试。
/// - 状态文件损坏或丢失：改用备份文件中的记录执行同样的处理；备份也不可用时返回错误，
///   由界面提示用户手动处理（显示设置已写入注册表，此时桌面可能停留在切换后的分辨率）。
pub fn self_heal(
    monitor: &mut Monitor,
    processes: &ProcessTable,
    state_path: &Path,
) -> Result<(), OpsError> {
    let state = match persist::load(state_path) {
        Ok(LoadedState::Clean) => return Ok(()),
        Ok(LoadedState::Pending(state)) => state,
        Err(err) => match persist::load_backup(state_path) {
            Ok(Some(state)) => {
                error!("状态文件无法读取（{err}），改用备份记录恢复桌面");
                state
            }
            Ok(None) => return Err(err.into()),
            Err(backup_err) => {
                error!("状态文件与备份都无法读取：{err}；{backup_err}");
                return Err(err.into());
            }
        },
    };

    if processes.contains(&state.process) {
        emit(Event::Adopted {
            process: &state.process,
        });
        monitor.adopt_applied();
        return Ok(());
    }
    info!("启动自检：发现上次切换尚未恢复，立即恢复桌面");
    monitor.mark_restore_pending();
    match restore_mode(&state) {
        Ok(()) => {
            // 恢复成功后重建状态文件，即使它是根据备份恢复的
            if let Err(err) = persist::write_restored(state_path, &state) {
                warn!("恢复成功，但更新状态文件失败：{err}");
            }
            monitor.on_restore(RestoreOutcome::Restored);
            Ok(())
        }
        Err(err) => {
            error!("启动自愈失败，已进入暂停状态：{err}");
            monitor.on_restore(RestoreOutcome::Failed);
            Err(err)
        }
    }
}

/// 用户选择暂停：如果桌面已被切换，先恢复再进入暂停状态。
pub fn pause(monitor: &mut Monitor, state_path: &Path) {
    if monitor.pause() == Some(Action::Restore) {
        match restore(state_path) {
            Ok(()) => monitor.on_restore(RestoreOutcome::Restored),
            Err(err) => {
                error!("暂停前恢复桌面失败：{err}");
                monitor.on_restore(RestoreOutcome::Failed);
            }
        }
    }
}

/// 工具退出：如果桌面已被切换，先恢复再退出。
///
/// 恢复失败时状态文件保持待恢复状态，下次启动工具时会再次尝试。
pub fn shutdown(monitor: &mut Monitor, state_path: &Path) {
    if monitor.shutdown() == Some(Action::Restore) {
        match restore(state_path) {
            Ok(()) => monitor.on_restore(RestoreOutcome::Restored),
            Err(err) => {
                error!("退出前恢复桌面失败，下次启动时将再次尝试：{err}");
                monitor.on_restore(RestoreOutcome::Failed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Enforcement, MAX_SWITCHES, SWITCH_WINDOW, correction_needed, pause, restore, self_heal,
        shutdown,
    };
    #[cfg(not(windows))]
    use super::{OpsError, apply, run_cycle};
    use crate::display::DisplayMode;
    #[cfg(not(windows))]
    use crate::display::{Display, DisplayError};
    use crate::monitor::{Action, Monitor, State};
    use crate::persist::{ModeRecord, StateFile, mark_applied};
    use crate::process::ProcessTable;
    use crate::rules::{RefreshPolicy, Rule, RuleSet};
    use std::time::{Duration, Instant};

    fn temp_state_path() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        (dir, path)
    }

    /// 一条以当前测试进程为目标进程的规则
    fn own_rule() -> RuleSet {
        let exe = std::env::current_exe().expect("应能获取可执行文件路径");
        let name = exe
            .file_name()
            .expect("应能获取可执行文件名")
            .to_string_lossy()
            .to_string();
        #[cfg(not(windows))]
        let name = name.strip_suffix(".exe").unwrap_or(&name).to_string();
        RuleSet::new(vec![
            Rule::new(name, 1920, 1200, RefreshPolicy::Match).expect("规则应合法"),
        ])
        .expect("规则表应合法")
    }

    fn pending_state() -> StateFile {
        StateFile {
            restore_pending: true,
            device: r"\\.\DISPLAY1".to_string(),
            original: ModeRecord {
                width: 2560,
                height: 1440,
                refresh: 144,
            },
            process: "resmatch-no-such-process.exe".to_string(),
        }
    }

    #[test]
    fn 没有待恢复记录时恢复不做任何改动() {
        let (_dir, path) = temp_state_path();
        restore(&path).expect("没有记录时不应报错");
        assert!(!path.exists());
    }

    #[test]
    fn 目标进程仍在运行时启动自愈接管为已切换状态() {
        let (_dir, path) = temp_state_path();
        let mut state = pending_state();
        state.process = own_rule().rules[0].process.clone();
        mark_applied(&path, &state).expect("应能写入状态文件");
        let mut monitor = Monitor::new();

        self_heal(
            &mut monitor,
            &ProcessTable::capture().expect("应能采集进程列表"),
            &path,
        )
        .expect("目标进程仍在运行时应接管成功");

        assert_eq!(monitor.state(), State::Applied);
        assert!(monitor.restore_owed());
        // 状态文件保持待恢复状态
        assert_eq!(
            crate::persist::load(&path).unwrap(),
            crate::persist::LoadedState::Pending(state)
        );
    }

    #[test]
    fn 没有待恢复记录时启动自愈不改变状态() {
        let (_dir, path) = temp_state_path();
        let mut monitor = Monitor::new();

        self_heal(
            &mut monitor,
            &ProcessTable::capture().expect("应能采集进程列表"),
            &path,
        )
        .expect("没有记录时不应报错");

        assert_eq!(monitor.state(), State::Idle);
        assert!(!monitor.restore_owed());
    }

    #[test]
    fn 暂停时恢复成功会清除待恢复标记并允许继续监听() {
        let (_dir, path) = temp_state_path();
        let mut monitor = Monitor::new();
        monitor.adopt_applied();

        pause(&mut monitor, &path);

        assert_eq!(monitor.state(), State::Paused);
        assert!(!monitor.restore_owed());
        // 继续监听后目标进程仍在运行，应能再次下发切换
        monitor.resume();
        assert_eq!(monitor.tick(true), Some(Action::Apply));
    }

    #[test]
    fn 退出时恢复成功会清除待恢复标记() {
        let (_dir, path) = temp_state_path();
        let mut monitor = Monitor::new();
        monitor.adopt_applied();

        shutdown(&mut monitor, &path);

        assert!(!monitor.restore_owed());
    }

    #[cfg(not(windows))]
    #[test]
    fn 非_windows_平台上切换返回不支持且不写入状态文件() {
        let (_dir, path) = temp_state_path();
        let rules = own_rule();
        let display =
            Display::primary().unwrap_or_else(|_| Display::by_device_name(r"\\.\DISPLAY1"));

        let result = apply(&display, &rules.rules[0], &path);

        assert!(matches!(
            result,
            Err(OpsError::Display(DisplayError::UnsupportedPlatform))
        ));
        assert!(!path.exists());
    }

    #[cfg(not(windows))]
    #[test]
    fn 非_windows_平台上启动自愈恢复失败时进入暂停状态() {
        let (_dir, path) = temp_state_path();
        mark_applied(&path, &pending_state()).expect("应能写入状态文件");
        let mut monitor = Monitor::new();

        let result = self_heal(
            &mut monitor,
            &ProcessTable::capture().expect("应能采集进程列表"),
            &path,
        );

        assert!(result.is_err());
        assert_eq!(monitor.state(), State::Paused);
        assert!(monitor.restore_owed());
    }

    #[cfg(not(windows))]
    #[test]
    fn 检测周期中切换失败后不再重复下发切换() {
        let (_dir, path) = temp_state_path();
        let rules = own_rule();
        let processes = ProcessTable::capture().expect("应能采集进程列表");
        let mut monitor = Monitor::new();

        // 非 Windows 平台上切换必然失败，状态机应保持监听状态
        run_cycle(
            &mut monitor,
            &rules,
            &processes,
            &path,
            &mut Enforcement::new(),
        );
        assert_eq!(monitor.state(), State::Idle);
        assert!(!monitor.restore_owed());

        // 目标进程仍在运行，不应再次尝试切换
        assert_eq!(monitor.tick(true), None);
    }

    fn rule() -> Rule {
        Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).expect("规则应合法")
    }

    fn mode(width: u32, height: u32, refresh: u32) -> DisplayMode {
        DisplayMode {
            width,
            height,
            refresh,
        }
    }

    #[test]
    fn 当前模式与持久模式都一致时不需要纠正() {
        assert_eq!(
            correction_needed(
                &rule(),
                &mode(1920, 1200, 240),
                Some(&mode(1920, 1200, 240))
            ),
            None
        );
        // 无法读取持久模式时只看当前模式
        assert_eq!(
            correction_needed(&rule(), &mode(1920, 1200, 240), None),
            None
        );
    }

    #[test]
    fn 仅持久模式不一致时只需同步() {
        assert_eq!(
            correction_needed(
                &rule(),
                &mode(1920, 1200, 240),
                Some(&mode(2560, 1440, 240))
            ),
            Some(super::Correction::SyncPersistent)
        );
    }

    #[test]
    fn 当前模式被改动时需要重新切换() {
        assert_eq!(
            correction_needed(
                &rule(),
                &mode(2560, 1440, 240),
                Some(&mode(1920, 1200, 240))
            ),
            Some(super::Correction::Reswitch)
        );
    }

    #[test]
    fn 失败后进入退避且只提示一次() {
        let now = Instant::now();
        let mut enforcement = Enforcement::new();

        assert!(enforcement.record_failure(now));
        assert!(!enforcement.ready(now + Duration::from_millis(500)));
        assert!(enforcement.ready(now + Duration::from_secs(2)));
        // 退避结束后的再次失败属于同一串失败，不再重复提示
        assert!(!enforcement.record_failure(now + Duration::from_secs(3)));
        assert!(!enforcement.ready(now + Duration::from_secs(5)));
        // 第二次退避更长
        assert!(enforcement.ready(now + Duration::from_secs(7)));

        enforcement.reset();
        assert!(enforcement.ready(now));
        assert!(enforcement.record_failure(now));
    }

    #[test]
    fn 短时间内切换过多会暂停自动纠正() {
        let now = Instant::now();
        let mut enforcement = Enforcement::new();

        for second in 0..MAX_SWITCHES {
            assert!(!enforcement.record_switch(now + Duration::from_secs(second as u64)));
        }
        assert!(!enforcement.suspended());
        assert!(enforcement.record_switch(now + Duration::from_secs(3)));
        assert!(enforcement.suspended());
        // 之后不再重复报告“刚进入暂停”
        assert!(!enforcement.record_switch(now + Duration::from_secs(4)));

        // 显示模式恢复一致不会立即解除暂停，避免与游戏来回切换时反复触发
        enforcement.settle(now + Duration::from_secs(5));
        assert!(enforcement.suspended());
        // 限频窗口过去后解除
        enforcement.settle(now + SWITCH_WINDOW + Duration::from_secs(5));
        assert!(!enforcement.suspended());

        enforcement.reset();
        assert!(!enforcement.suspended());
    }

    #[test]
    fn 切换记录超出限频窗口后不再计数() {
        let now = Instant::now();
        let mut enforcement = Enforcement::new();
        for second in 0..MAX_SWITCHES {
            enforcement.record_switch(now + Duration::from_secs(second as u64));
        }
        // 距离最早的切换已超过窗口，此时再切换不会触发暂停
        assert!(!enforcement.record_switch(now + SWITCH_WINDOW + Duration::from_secs(1)));
        assert!(!enforcement.suspended());
    }

    #[cfg(not(windows))]
    #[test]
    fn 状态文件损坏时改用备份记录处理() {
        let (_dir, path) = temp_state_path();
        mark_applied(&path, &pending_state()).expect("应能写入状态文件");
        std::fs::write(&path, "{ not json").expect("应能写入损坏内容");
        let mut monitor = Monitor::new();

        // 备份中的进程没有运行：会尝试恢复（非 Windows 平台必然失败并进入暂停）
        let result = self_heal(
            &mut monitor,
            &ProcessTable::capture().expect("应能采集进程列表"),
            &path,
        );

        assert!(result.is_err());
        assert_eq!(monitor.state(), State::Paused);
        assert!(monitor.restore_owed());
    }

    #[test]
    fn 状态文件与备份都不可用时返回错误且不改变状态() {
        let (dir, path) = temp_state_path();
        std::fs::write(&path, "{ not json").expect("应能写入损坏内容");
        let mut monitor = Monitor::new();

        let result = self_heal(
            &mut monitor,
            &ProcessTable::capture().expect("应能采集进程列表"),
            &path,
        );

        assert!(result.is_err());
        assert_eq!(monitor.state(), State::Idle);
        assert!(!monitor.restore_owed());
        drop(dir);
    }
}
