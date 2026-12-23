//! 完整流程：组合状态机、显示模式、进程检测与状态文件，完成切换、恢复与启动自愈。
//!
//! 本模块负责决定各步骤的先后顺序，并输出事件日志：
//!
//! - **切换**：先写入状态文件，再切换显示模式。写入失败时不切换；切换失败时把状态文件改回。
//!   这样不会出现“桌面已经切换，但没有留下恢复记录”的情况。
//! - **恢复**：先恢复显示模式，成功后再更新状态文件。恢复失败时状态文件保持待恢复状态，
//!   下次启动工具时可以再次尝试。

use std::fmt;
use std::path::Path;

use log::{error, info, warn};

use crate::display::{Display, DisplayError, DisplayMode};
use crate::log::{Event, emit};
use crate::monitor::{Action, ApplyOutcome, Monitor, RestoreOutcome};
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

/// 切换到规则指定的显示模式。
///
/// 桌面已经处于目标显示模式时不做任何改动。
pub fn apply(display: &Display, rule: &Rule, state_path: &Path) -> Result<ApplyOutcome, OpsError> {
    let current = display.current_mode()?;
    if rule.matches_mode(&current) {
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
    let display = Display::by_device_name(&state.device);
    let original: DisplayMode = state.original.into();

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
            persist::mark_restored(state_path)?;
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

/// 推进一个检测周期：根据规则命中情况驱动状态机，并执行状态机要求的动作。
pub fn run_cycle(
    monitor: &mut Monitor,
    rules: &RuleSet,
    processes: &ProcessTable,
    state_path: &Path,
) {
    let matched = rules.first_match(processes);
    match monitor.tick(matched.is_some()) {
        Some(Action::Apply) => {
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
            let outcome = restore(state_path)
                .map(|()| RestoreOutcome::Restored)
                .unwrap_or(RestoreOutcome::Failed);
            monitor.on_restore(outcome);
        }
        None => {}
    }
}

/// 启动自愈：检查上次是否留有未完成的恢复，并立即处理。
///
/// - 没有待恢复的记录：不做任何改动。
/// - 有记录且目标进程仍在运行：桌面此时应处于目标分辨率，接管为已切换状态，等目标进程退出后再恢复。
/// - 有记录且目标进程没有运行：立即恢复桌面；恢复失败时进入暂停状态，并保留记录等待下次启动重试。
pub fn self_heal(monitor: &mut Monitor, processes: &ProcessTable, state_path: &Path) {
    match persist::load(state_path) {
        Ok(LoadedState::Clean) => {}
        Ok(LoadedState::Pending(state)) => {
            if processes.contains(&state.process) {
                emit(Event::Adopted {
                    process: &state.process,
                });
                monitor.adopt_applied();
                return;
            }
            info!("启动自检：发现上次切换尚未恢复，立即恢复桌面");
            monitor.mark_restore_pending();
            match restore(state_path) {
                Ok(()) => monitor.on_restore(RestoreOutcome::Restored),
                Err(err) => {
                    error!("启动自愈失败，已进入暂停状态：{err}");
                    monitor.on_restore(RestoreOutcome::Failed);
                }
            }
        }
        Err(err) => {
            // 状态文件损坏时无法得知原显示模式，只能提示用户手动处理
            error!("启动自检无法执行，如桌面分辨率不正常请手动调整：{err}");
        }
    }
}

/// 用户选择暂停：如果桌面已被切换，先恢复再进入暂停状态。
pub fn pause(monitor: &mut Monitor, state_path: &Path) {
    if monitor.pause() == Some(Action::Restore)
        && let Err(err) = restore(state_path)
    {
        error!("暂停前恢复桌面失败：{err}");
    }
}

/// 工具退出：如果桌面已被切换，先恢复再退出。
///
/// 恢复失败时状态文件保持待恢复状态，下次启动工具时会再次尝试。
pub fn shutdown(monitor: &mut Monitor, state_path: &Path) {
    if monitor.shutdown() == Some(Action::Restore)
        && let Err(err) = restore(state_path)
    {
        error!("退出前恢复桌面失败，下次启动时将再次尝试：{err}");
    }
}

#[cfg(test)]
mod tests {
    use super::{OpsError, apply, restore, run_cycle, self_heal};
    use crate::display::{Display, DisplayError};
    use crate::monitor::{Monitor, State};
    use crate::persist::{ModeRecord, StateFile, mark_applied};
    use crate::process::ProcessTable;
    use crate::rules::{RefreshPolicy, Rule, RuleSet};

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
        );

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
        );

        assert_eq!(monitor.state(), State::Idle);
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

        self_heal(
            &mut monitor,
            &ProcessTable::capture().expect("应能采集进程列表"),
            &path,
        );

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
        run_cycle(&mut monitor, &rules, &processes, &path);
        assert_eq!(monitor.state(), State::Idle);
        assert!(!monitor.restore_owed());

        // 目标进程仍在运行，不应再次尝试切换
        assert_eq!(monitor.tick(true), None);
    }
}
