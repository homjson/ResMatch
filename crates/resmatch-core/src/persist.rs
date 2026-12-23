//! 状态持久化：读写状态文件，记录“已切换、尚未恢复”的桌面状态。
//!
//! 状态文件保存在用户数据目录下（Windows 上为 `%APPDATA%\ResMatch\state.json`），
//! 内容示例：
//!
//! ```json
//! {
//!   "restore_pending": true,
//!   "device": "\\\\.\\DISPLAY1",
//!   "original": { "width": 2560, "height": 1440, "refresh": 144 },
//!   "process": "cs2.exe"
//! }
//! ```
//!
//! 工具每次启动时读取该文件：如果 `restore_pending` 为 `true`，说明上次切换后没有正常恢复，
//! 需要立即执行恢复。

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::display::DisplayMode;

/// 状态文件中记录的一个显示模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeRecord {
    /// 宽度
    pub width: u32,
    /// 高度
    pub height: u32,
    /// 刷新率
    pub refresh: u32,
}

impl From<DisplayMode> for ModeRecord {
    fn from(mode: DisplayMode) -> Self {
        ModeRecord {
            width: mode.width,
            height: mode.height,
            refresh: mode.refresh,
        }
    }
}

impl From<ModeRecord> for DisplayMode {
    fn from(record: ModeRecord) -> Self {
        DisplayMode {
            width: record.width,
            height: record.height,
            refresh: record.refresh,
        }
    }
}

/// 状态文件的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateFile {
    /// 桌面是否仍处于切换后的状态
    pub restore_pending: bool,
    /// 被切换的显示器设备名，例如 `\\.\DISPLAY1`
    pub device: String,
    /// 切换前的显示模式
    pub original: ModeRecord,
    /// 触发切换的进程名
    pub process: String,
}

/// 读取状态文件得到的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadedState {
    /// 没有需要恢复的记录：文件不存在，或上次已经恢复完成
    Clean,
    /// 存在尚未恢复的记录
    Pending(StateFile),
}

/// 读写状态文件失败的原因。
#[derive(Debug)]
pub enum StateError {
    /// 文件读写失败
    Io(io::Error),
    /// 文件内容不是合法的 JSON
    Parse(serde_json::Error),
    /// 文件内容合法但字段取值不正确
    Invalid(&'static str),
    /// 当前平台没有用户数据目录
    UnsupportedPlatform,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::Io(err) => write!(f, "状态文件读写失败：{err}"),
            StateError::Parse(err) => write!(f, "状态文件内容损坏：{err}"),
            StateError::Invalid(reason) => write!(f, "状态文件内容不正确：{reason}"),
            StateError::UnsupportedPlatform => write!(f, "当前平台不支持状态文件"),
        }
    }
}

impl std::error::Error for StateError {}

/// 应用数据目录。Windows 上为 `%APPDATA%\ResMatch`，配置文件、状态文件、日志与锁文件都保存在这里。
pub fn app_data_dir() -> Result<PathBuf, StateError> {
    let base = std::env::var_os("APPDATA").ok_or(StateError::UnsupportedPlatform)?;
    Ok(PathBuf::from(base).join("ResMatch"))
}

/// 默认的状态文件路径。
pub fn default_state_path() -> Result<PathBuf, StateError> {
    Ok(app_data_dir()?.join("state.json"))
}

/// 先写入同目录下的临时文件，再替换目标文件。
///
/// 写入过程中如果程序被中断，目标文件仍然是上一次的完整内容，不会留下残缺的数据。
pub(crate) fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = path.with_extension("tmp");
    {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    fs::rename(&temp_path, path)
}

/// 读取状态文件。
///
/// 文件不存在时视为没有需要恢复的记录。
pub fn load(path: &Path) -> Result<LoadedState, StateError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(LoadedState::Clean),
        Err(err) => return Err(StateError::Io(err)),
    };
    let state: StateFile = serde_json::from_str(&text).map_err(StateError::Parse)?;
    if !state.restore_pending {
        return Ok(LoadedState::Clean);
    }
    validate(&state)?;
    Ok(LoadedState::Pending(state))
}

/// 原始显示模式备份的文件名，与状态文件位于同一目录。
///
/// 显示设置会同步写入注册表，状态文件是恢复原分辨率的唯一依据；
/// 备份用于状态文件损坏或丢失时兜底。
const BACKUP_FILE: &str = "original.json";

/// 状态文件对应的备份文件路径。
fn backup_path(path: &Path) -> PathBuf {
    path.with_file_name(BACKUP_FILE)
}

/// 记录一次成功的切换：`restore_pending` 写为 `true`。
///
/// 写入状态文件之前先把同一份记录写入备份文件，两份文件内容互为副本。
pub fn mark_applied(path: &Path, state: &StateFile) -> Result<(), StateError> {
    let mut state = state.clone();
    state.restore_pending = true;
    validate(&state)?;
    let text = serde_json::to_string_pretty(&state).expect("状态文件可以序列化为 JSON");
    write_atomically(&backup_path(path), text.as_bytes()).map_err(StateError::Io)?;
    write_atomically(path, text.as_bytes()).map_err(StateError::Io)
}

/// 读取备份文件中的记录。备份不存在时返回 `None`。
pub fn load_backup(path: &Path) -> Result<Option<StateFile>, StateError> {
    let backup = backup_path(path);
    let text = match fs::read_to_string(&backup) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(StateError::Io(err)),
    };
    let state: StateFile = serde_json::from_str(&text).map_err(StateError::Parse)?;
    validate(&state)?;
    Ok(Some(state))
}

/// 用指定的记录重写状态文件，并标记为已恢复。
///
/// 用于状态文件损坏、根据备份完成恢复之后重建状态文件。
pub fn write_restored(path: &Path, state: &StateFile) -> Result<(), StateError> {
    let mut state = state.clone();
    state.restore_pending = false;
    validate(&state)?;
    let text = serde_json::to_string_pretty(&state).expect("状态文件可以序列化为 JSON");
    write_atomically(path, text.as_bytes()).map_err(StateError::Io)
}

/// 记录一次成功的恢复：把 `restore_pending` 改为 `false`。
///
/// 文件不存在时不需要做任何改动。
pub fn mark_restored(path: &Path) -> Result<(), StateError> {
    let LoadedState::Pending(mut state) = load(path)? else {
        return Ok(());
    };
    state.restore_pending = false;
    let text = serde_json::to_string_pretty(&state).expect("状态文件可以序列化为 JSON");
    write_atomically(path, text.as_bytes()).map_err(StateError::Io)
}

/// 校验状态文件中的字段。
fn validate(state: &StateFile) -> Result<(), StateError> {
    if state.device.trim().is_empty() {
        return Err(StateError::Invalid("显示器设备名不能为空"));
    }
    if state.process.trim().is_empty() {
        return Err(StateError::Invalid("进程名不能为空"));
    }
    if state.original.width == 0 || state.original.height == 0 {
        return Err(StateError::Invalid("原显示模式的宽高必须大于 0"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        LoadedState, ModeRecord, StateError, StateFile, default_state_path, load, load_backup,
        mark_applied, mark_restored, write_restored,
    };

    /// 一条处于待恢复状态的记录
    fn pending_state() -> StateFile {
        StateFile {
            restore_pending: true,
            device: "\\\\.\\DISPLAY1".to_string(),
            original: ModeRecord {
                width: 2560,
                height: 1440,
                refresh: 144,
            },
            process: "cs2.exe".to_string(),
        }
    }

    #[test]
    fn 状态文件不存在时视为无需恢复() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        assert_eq!(
            load(&dir.path().join("state.json")).unwrap(),
            LoadedState::Clean
        );
    }

    #[test]
    fn 写入待恢复记录后可以读出() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("ResMatch").join("state.json");

        mark_applied(&path, &pending_state()).expect("应能写入状态文件");

        assert_eq!(load(&path).unwrap(), LoadedState::Pending(pending_state()));
    }

    #[test]
    fn 标记恢复完成后不再视为待恢复() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        mark_applied(&path, &pending_state()).expect("应能写入状态文件");

        mark_restored(&path).expect("应能更新状态文件");

        assert_eq!(load(&path).unwrap(), LoadedState::Clean);
        // 重复标记恢复完成不会报错
        mark_restored(&path).expect("应能重复标记恢复完成");
    }

    #[test]
    fn 状态文件不存在时标记恢复完成不报错() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        mark_restored(&dir.path().join("state.json")).expect("不应报错");
    }

    #[test]
    fn 状态文件内容损坏时返回解析错误() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        std::fs::write(&path, "{ not json").expect("应能写入测试文件");

        assert!(matches!(load(&path), Err(StateError::Parse(_))));
    }

    #[test]
    fn 状态文件字段不正确时返回校验错误() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            r#"{"restore_pending":true,"device":"","original":{"width":0,"height":1440,"refresh":144},"process":"cs2.exe"}"#,
        )
        .expect("应能写入测试文件");

        assert!(matches!(load(&path), Err(StateError::Invalid(_))));
    }

    #[test]
    fn 写入后只保留状态文件与备份文件() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        mark_applied(&path, &pending_state()).expect("应能写入状态文件");

        let mut entries: Vec<_> = std::fs::read_dir(dir.path())
            .expect("应能读取目录")
            .map(|entry| entry.expect("应能读取目录项").file_name())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec![
                std::ffi::OsString::from("original.json"),
                std::ffi::OsString::from("state.json")
            ]
        );
    }

    #[test]
    fn 状态文件损坏时可以从备份读出原始记录() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        mark_applied(&path, &pending_state()).expect("应能写入状态文件");
        std::fs::write(&path, "{ not json").expect("应能写入损坏内容");

        assert_eq!(
            load_backup(&path).expect("应能读取备份"),
            Some(pending_state())
        );
    }

    #[test]
    fn 没有备份时返回空() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        assert_eq!(
            load_backup(&dir.path().join("state.json")).expect("不应报错"),
            None
        );
    }

    #[test]
    fn 按备份重建的状态文件标记为已恢复() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("state.json");
        write_restored(&path, &pending_state()).expect("应能重建状态文件");
        assert_eq!(load(&path).unwrap(), LoadedState::Clean);
    }

    #[test]
    fn 默认状态文件路径位于用户数据目录下() {
        let result = default_state_path();
        if std::env::var_os("APPDATA").is_some() {
            let path = result.expect("应能取得默认路径");
            assert!(path.ends_with("ResMatch/state.json"));
        } else {
            assert!(matches!(result, Err(StateError::UnsupportedPlatform)));
        }
    }
}
