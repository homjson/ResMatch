//! 日志：统一定义需要记录的事件及其文案（PRD FR-25），并提供日志文件输出（PRD FR-26）。
//!
//! 事件通过 `log` crate 输出。入口程序调用 [`init`] 初始化日志，之后日志按天写入日志文件，
//! 可以选择同时输出到控制台。

use std::collections::VecDeque;
use std::fmt;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

use log::Level;

use crate::display::DisplayMode;

/// 需要记录的事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    /// 检测到目标进程
    TargetDetected {
        /// 目标进程名
        process: &'a str,
    },
    /// 桌面已经处于目标显示模式，没有做任何改动
    AlreadyTarget {
        /// 目标进程名
        process: &'a str,
        /// 当前显示模式
        mode: DisplayMode,
    },
    /// 切换成功
    Switched {
        /// 目标进程名
        process: &'a str,
        /// 切换前的显示模式
        from: DisplayMode,
        /// 切换后的显示模式
        to: DisplayMode,
    },
    /// 切换失败
    SwitchFailed {
        /// 目标进程名
        process: &'a str,
        /// 失败原因
        reason: &'a str,
    },
    /// 恢复成功
    Restored {
        /// 恢复后的显示模式
        mode: DisplayMode,
    },
    /// 恢复失败
    RestoreFailed {
        /// 失败原因
        reason: &'a str,
    },
    /// 启动时发现上次切换尚未恢复，目标进程仍在运行，已接管
    Adopted {
        /// 目标进程名
        process: &'a str,
    },
    /// 目标进程仍在运行时，桌面显示模式被外部改动，已重新切换回目标值
    Reapplied {
        /// 目标进程名
        process: &'a str,
        /// 外部改动后的显示模式
        from: DisplayMode,
        /// 重新切换后的显示模式
        to: DisplayMode,
    },
    /// 系统持久化桌面模式与规则目标不一致，已同步
    PersistentSynced {
        /// 目标进程名
        process: &'a str,
        /// 同步后的显示模式
        mode: DisplayMode,
    },
}

impl Event<'_> {
    /// 事件对应的日志级别。
    pub fn level(&self) -> Level {
        match self {
            Event::TargetDetected { .. }
            | Event::AlreadyTarget { .. }
            | Event::Switched { .. }
            | Event::Restored { .. }
            | Event::Adopted { .. }
            | Event::Reapplied { .. }
            | Event::PersistentSynced { .. } => Level::Info,
            Event::SwitchFailed { .. } | Event::RestoreFailed { .. } => Level::Error,
        }
    }

    /// 事件的文案。
    pub fn message(&self) -> String {
        match self {
            Event::TargetDetected { process } => format!("检测到目标进程 {process}"),
            Event::AlreadyTarget { process, mode } => {
                format!("桌面已是目标显示模式 {mode}，不做改动（{process}）")
            }
            Event::Switched { process, from, to } => {
                format!("切换成功：{from} → {to}（{process}）")
            }
            Event::SwitchFailed { process, reason } => {
                format!("切换失败：{reason}（{process}）")
            }
            Event::Restored { mode } => format!("恢复成功：桌面显示模式为 {mode}"),
            Event::RestoreFailed { reason } => format!("恢复失败：{reason}"),
            Event::Adopted { process } => {
                format!(
                    "启动自检：上次切换尚未恢复，目标进程 {process} 仍在运行，已接管为已切换状态"
                )
            }
            Event::Reapplied { process, from, to } => {
                format!("桌面显示模式被外部改动，已重新切换：{from} → {to}（{process}）")
            }
            Event::PersistentSynced { process, mode } => {
                format!("已同步系统桌面显示模式：{mode}（{process}）")
            }
        }
    }
}

impl fmt::Display for Event<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

/// 输出一条事件日志。
pub fn emit(event: Event<'_>) {
    log::log!(event.level(), "{event}");
}

/// 在内存中保留的最近日志条数，供界面显示“最近日志”。
const RECENT_LOG_CAPACITY: usize = 200;

/// 最近的日志记录，按时间先后排列。
static RECENT_LOGS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// 取得最近的日志记录，按时间先后排列。
pub fn recent_logs() -> Vec<String> {
    RECENT_LOGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// 把一条日志记录追加到最近日志的末尾，超出容量时丢弃最早的一条。
fn push_recent_log(line: &str) {
    let mut logs = RECENT_LOGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if logs.len() >= RECENT_LOG_CAPACITY {
        logs.pop_front();
    }
    logs.push_back(line.to_string());
}

/// 日志文件的文件名前缀。
const LOG_FILE_PREFIX: &str = "resmatch-";
/// 日志文件的扩展名。
const LOG_FILE_SUFFIX: &str = ".log";

/// 日志输出配置。
#[derive(Debug, Clone)]
pub struct LogConfig {
    /// 日志目录。为 `None` 时不写日志文件。
    pub log_dir: Option<PathBuf>,
    /// 是否同时输出到控制台（标准错误）。
    pub console: bool,
    /// 保留最近多少天的日志文件。每天一个文件，更早的文件在初始化时删除。
    pub retention_days: u32,
}

/// 日志初始化失败的原因。
#[derive(Debug)]
pub enum LogInitError {
    /// 创建日志目录或清理旧日志失败
    Io(std::io::Error),
    /// 日志实现已经被初始化过
    AlreadyInitialized(log::SetLoggerError),
}

impl fmt::Display for LogInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LogInitError::Io(err) => write!(f, "初始化日志文件失败：{err}"),
            LogInitError::AlreadyInitialized(_) => write!(f, "日志已经被初始化过"),
        }
    }
}

impl std::error::Error for LogInitError {}

/// 初始化日志输出。
pub fn init(config: LogConfig) -> Result<(), LogInitError> {
    if let Some(dir) = &config.log_dir {
        std::fs::create_dir_all(dir).map_err(LogInitError::Io)?;
        remove_old_logs(dir, config.retention_days).map_err(LogInitError::Io)?;
    }
    let logger = FileLogger {
        state: Mutex::new(FileState {
            date: String::new(),
            file: None,
        }),
        log_dir: config.log_dir,
        console: config.console,
    };
    log::set_logger(Box::leak(Box::new(logger))).map_err(LogInitError::AlreadyInitialized)?;
    log::set_max_level(log::LevelFilter::Info);
    Ok(())
}

/// 删除超过保留数量的旧日志文件，返回删除的文件数。
///
/// 日志文件按日期命名，文件名的字典顺序与日期顺序一致，因此保留文件名最大的若干个即可。
fn remove_old_logs(dir: &Path, keep: u32) -> std::io::Result<usize> {
    let mut names: Vec<_> = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with(LOG_FILE_PREFIX) && name.ends_with(LOG_FILE_SUFFIX)
        })
        .collect();
    names.sort();
    let stale = names.len().saturating_sub(keep as usize);
    for name in &names[..stale] {
        std::fs::remove_file(dir.join(name))?;
    }
    Ok(stale)
}

/// 当前日期对应的日志文件名。
fn log_file_name(date: &str) -> String {
    format!("{LOG_FILE_PREFIX}{date}{LOG_FILE_SUFFIX}")
}

/// 当前时刻的本地时间文案。
fn local_time() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// 当前时刻的本地日期文案。
fn local_date() -> String {
    jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string()
}

/// 当前打开的日志文件及其对应的日期。
struct FileState {
    /// 日志文件对应的日期，日期变化时切换到新的文件
    date: String,
    /// 当前写入的日志文件；没有配置日志目录时为空
    file: Option<std::fs::File>,
}

/// 把日志写入文件（可选）和控制台（可选）的日志实现。
struct FileLogger {
    state: Mutex<FileState>,
    log_dir: Option<PathBuf>,
    console: bool,
}

impl FileLogger {
    /// 把一行日志写入文件。日期变化时先切换到新的日志文件。
    fn write_to_file(&self, state: &mut FileState, line: &str) {
        let Some(dir) = &self.log_dir else {
            return;
        };
        let date = local_date();
        if state.file.is_none() || state.date != date {
            let path = dir.join(log_file_name(&date));
            state.file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok();
            state.date = date;
        }
        if let Some(file) = &mut state.file
            && let Err(err) = writeln!(file, "{line}")
        {
            eprintln!("写入日志文件失败：{err}");
        }
    }
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        // 只记录本工具的日志，过滤界面框架与第三方依赖的输出
        metadata.level() <= log::Level::Info && metadata.target().starts_with("resmatch")
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "[{} {} {}] {}",
            local_time(),
            record.level(),
            record.target(),
            record.args()
        );
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        push_recent_log(&line);
        self.write_to_file(&mut state, &line);
        if self.console {
            eprintln!("{line}");
        }
    }

    fn flush(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(file) = &mut state.file {
            let _ = file.flush();
        }
    }
}

#[cfg(test)]
mod logger_tests {
    use super::{FileLogger, FileState, LOG_FILE_PREFIX, LOG_FILE_SUFFIX, remove_old_logs};
    use log::{Level, Log};
    use std::io::Write;
    use std::sync::Mutex;

    /// 构造一条内容固定的日志记录
    fn record() -> log::Record<'static> {
        log::RecordBuilder::new()
            .args(format_args!("测试日志"))
            .level(Level::Info)
            .target("resmatch_test")
            .build()
    }

    /// 创建一个不安装到全局的日志实现，便于在测试中直接调用
    fn logger(dir: Option<std::path::PathBuf>) -> FileLogger {
        FileLogger {
            state: Mutex::new(FileState {
                date: String::new(),
                file: None,
            }),
            log_dir: dir,
            console: false,
        }
    }

    #[test]
    fn 日志写入按日期命名的文件() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let logger = logger(Some(dir.path().to_path_buf()));

        logger.log(&record());

        let date = jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string();
        let contents = std::fs::read_to_string(
            dir.path()
                .join(format!("{LOG_FILE_PREFIX}{date}{LOG_FILE_SUFFIX}")),
        )
        .expect("应能读取日志文件");
        assert!(contents.contains("["));
        assert!(contents.contains(" INFO resmatch_test] 测试日志"));
        // 最近日志中也能查到这条记录
        assert!(
            super::recent_logs()
                .iter()
                .any(|line| line.contains("测试日志"))
        );
    }

    #[test]
    fn 低于信息级别的日志不输出() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let logger = logger(Some(dir.path().to_path_buf()));

        let debug = log::RecordBuilder::new()
            .args(format_args!("调试"))
            .level(Level::Debug)
            .target("resmatch_test")
            .build();
        logger.log(&debug);

        assert_eq!(
            std::fs::read_dir(dir.path()).expect("应能读取目录").count(),
            0
        );
    }

    #[test]
    fn 第三方依赖的日志不记录() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let logger = logger(Some(dir.path().to_path_buf()));

        let noise = log::RecordBuilder::new()
            .args(format_args!("System settings changed: Environment"))
            .level(Level::Info)
            .target("gpui_platform_windows::events")
            .build();
        logger.log(&noise);

        assert_eq!(
            std::fs::read_dir(dir.path()).expect("应能读取目录").count(),
            0
        );
    }

    #[test]
    fn 没有配置日志目录时不写文件也不报错() {
        let logger = logger(None);
        logger.log(&record());
    }

    #[test]
    fn 超过保留数量的旧日志会被删除() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        for date in ["2026-12-19", "2026-12-20", "2026-12-21"] {
            let mut file = std::fs::File::create(
                dir.path()
                    .join(format!("{LOG_FILE_PREFIX}{date}{LOG_FILE_SUFFIX}")),
            )
            .expect("应能创建日志文件");
            file.write_all(b"old\n").expect("应能写入日志文件");
        }
        std::fs::write(dir.path().join("other.txt"), "keep").expect("应能写入测试文件");

        let removed = remove_old_logs(dir.path(), 2).expect("应能清理旧日志");

        assert_eq!(removed, 1);
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("应能读取目录")
            .map(|entry| {
                entry
                    .expect("应能读取目录项")
                    .file_name()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "other.txt",
                "resmatch-2026-12-20.log",
                "resmatch-2026-12-21.log"
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::Event;
    use crate::display::DisplayMode;
    use log::Level;

    #[test]
    fn 失败类事件使用错误级别() {
        assert_eq!(
            Event::SwitchFailed {
                process: "cs2.exe",
                reason: "原因"
            }
            .level(),
            Level::Error
        );
        assert_eq!(
            Event::RestoreFailed { reason: "原因" }.level(),
            Level::Error
        );
    }

    #[test]
    fn 正常类事件使用信息级别() {
        assert_eq!(
            Event::TargetDetected { process: "cs2.exe" }.level(),
            Level::Info
        );
        assert_eq!(Event::Adopted { process: "cs2.exe" }.level(), Level::Info);
        assert_eq!(
            Event::Reapplied {
                process: "cs2.exe",
                from: DisplayMode {
                    width: 2560,
                    height: 1440,
                    refresh: 240,
                },
                to: DisplayMode {
                    width: 1920,
                    height: 1200,
                    refresh: 240,
                },
            }
            .level(),
            Level::Info
        );
    }

    #[test]
    fn 切换成功的文案包含前后显示模式() {
        let event = Event::Switched {
            process: "cs2.exe",
            from: DisplayMode {
                width: 2560,
                height: 1440,
                refresh: 144,
            },
            to: DisplayMode {
                width: 1920,
                height: 1200,
                refresh: 144,
            },
        };
        assert_eq!(
            event.message(),
            "切换成功：2560×1440@144 → 1920×1200@144（cs2.exe）"
        );
    }
}
