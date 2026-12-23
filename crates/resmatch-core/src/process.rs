//! 进程检测：判断指定名称的进程是否存在。
//!
//! 每个检测周期采集一次进程列表（[`ProcessTable::capture`]），之后可以在这份快照上
//! 反复查询多条规则涉及的进程名，不需要重复遍历系统进程。
//!
//! Windows 上的进程名带有 `.exe` 后缀（例如 `cs2.exe`），规则中的进程名应保持一致。

use sysinfo::{ProcessRefreshKind, RefreshKind, System};

/// 某一时刻的进程列表快照。
#[derive(Debug)]
pub struct ProcessTable {
    system: System,
}

impl ProcessTable {
    /// 采集当前时刻的进程列表。
    pub fn capture() -> Result<Self, sysinfo::Error> {
        let kinds = RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing());
        Ok(ProcessTable {
            system: System::new_with_specifics(kinds)?,
        })
    }

    /// 判断指定名称的进程是否存在。进程名比较不区分大小写。
    pub fn contains(&self, name: &str) -> bool {
        self.system
            .processes()
            .values()
            .any(|process| process.name().to_string_lossy().eq_ignore_ascii_case(name))
    }

    /// 列出当前运行的全部进程名，去重后按字母顺序排列。用于在界面中选择目标进程。
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .system
            .processes()
            .values()
            .map(|process| process.name().to_string_lossy().to_string())
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        names
    }
}

#[cfg(test)]
mod tests {
    use super::ProcessTable;

    /// 当前测试进程自身的进程名。Windows 上带有 `.exe` 后缀，其他平台没有。
    fn own_process_name() -> String {
        let exe = std::env::current_exe().expect("应能获取可执行文件路径");
        let name = exe
            .file_name()
            .expect("应能获取可执行文件名")
            .to_string_lossy()
            .to_string();
        #[cfg(windows)]
        return name;
        #[cfg(not(windows))]
        return name.strip_suffix(".exe").unwrap_or(&name).to_string();
    }

    #[test]
    fn 进程名比较不区分大小写() {
        let table = ProcessTable::capture().expect("应能采集进程列表");
        let name = own_process_name();

        assert!(table.contains(&name));
        assert!(table.contains(&name.to_uppercase()));
    }

    #[test]
    fn 不存在的进程名不会被判定为存在() {
        let table = ProcessTable::capture().expect("应能采集进程列表");
        assert!(!table.contains("resmatch-no-such-process.exe"));
    }
}
