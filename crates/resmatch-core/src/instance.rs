//! 单实例运行：保证同一时间只有一个工具实例在运行（PRD FR-24）。
//!
//! 实现方式是对应用数据目录下的锁文件加排他锁。锁由操作系统持有，实例正常退出或被强制结束时
//! 锁自动释放，不会出现“上次异常退出后无法再次启动”的情况。

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// 默认的锁文件路径。Windows 上为 `%APPDATA%\ResMatch\resmatch.lock`。
pub fn default_lock_path() -> Result<PathBuf, crate::persist::StateError> {
    Ok(crate::persist::app_data_dir()?.join("resmatch.lock"))
}

/// 取得单实例锁失败的原因。
#[derive(Debug)]
pub enum LockError {
    /// 已经有另一个实例在运行
    AlreadyRunning,
    /// 创建或打开锁文件失败
    Io(io::Error),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::AlreadyRunning => write!(f, "已有另一个 ResMatch 实例在运行"),
            LockError::Io(err) => write!(f, "打开锁文件失败：{err}"),
        }
    }
}

impl std::error::Error for LockError {}

/// 单实例锁。持有它的实例存活期间，其他实例无法取得同一把锁；实例退出时锁自动释放。
#[derive(Debug)]
pub struct InstanceLock {
    /// 被加锁的文件。必须一直保持打开，文件关闭时锁随之释放。
    _file: File,
}

/// 取得单实例锁。
pub fn acquire(path: &Path) -> Result<InstanceLock, LockError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(LockError::Io)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(LockError::Io)?;
    match file.try_lock() {
        Ok(()) => Ok(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(LockError::AlreadyRunning),
        Err(TryLockError::Error(err)) => Err(LockError::Io(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::{LockError, acquire};

    #[test]
    fn 同一锁文件只能被取得一次() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("nested").join("resmatch.lock");

        let first = acquire(&path).expect("第一次应能取得锁");
        assert!(matches!(acquire(&path), Err(LockError::AlreadyRunning)));

        // 释放后可以再次取得
        drop(first);
        assert!(acquire(&path).is_ok());
    }
}
