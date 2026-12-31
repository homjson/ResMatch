//! 规则：数据结构、校验，以及配置文件的读写。

use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::display::{DisplayMode, refresh_matches};
use crate::persist::write_atomically;
use crate::process::ProcessTable;

/// 刷新率策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RefreshPolicy {
    /// 跟随桌面当前刷新率
    #[default]
    Match,
    /// 使用指定的数值
    Fixed(u32),
}

/// 配置文件中刷新率字段的原始形态：数值或文本。
#[derive(Deserialize)]
#[serde(untagged)]
enum RefreshRepr {
    Number(u32),
    Text(String),
}

impl<'de> Deserialize<'de> for RefreshPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        use serde::de::Error;

        match RefreshRepr::deserialize(deserializer)? {
            RefreshRepr::Number(value) => Ok(RefreshPolicy::Fixed(value)),
            RefreshRepr::Text(text) if text.eq_ignore_ascii_case("match") => {
                Ok(RefreshPolicy::Match)
            }
            RefreshRepr::Text(text) => Err(D::Error::custom(format!(
                "无法识别的刷新率设置“{text}”，应填写 match 或具体数值"
            ))),
        }
    }
}

impl Serialize for RefreshPolicy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            RefreshPolicy::Match => serializer.serialize_str("match"),
            RefreshPolicy::Fixed(value) => serializer.serialize_u32(*value),
        }
    }
}

impl RefreshPolicy {
    /// 解析命令行中传入的刷新率设置。
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().eq_ignore_ascii_case("match") {
            return Ok(RefreshPolicy::Match);
        }
        match text.trim().parse::<u32>() {
            Ok(value) if value > 0 => Ok(RefreshPolicy::Fixed(value)),
            _ => Err(format!(
                "无法识别的刷新率设置“{text}”，应填写 match 或大于 0 的数值"
            )),
        }
    }
}

/// 一条规则：某个进程对应的显示模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// 目标进程名，例如 `cs2.exe`
    pub process: String,
    /// 目标宽度
    pub width: u32,
    /// 目标高度
    pub height: u32,
    /// 刷新率策略，默认跟随桌面当前刷新率
    #[serde(default)]
    pub refresh: RefreshPolicy,
    /// 规则是否启用，停用的规则不参与匹配
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

/// `enabled` 字段的默认值。
fn default_enabled() -> bool {
    true
}

/// 规则不合法的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    /// 进程名为空
    EmptyProcessName,
    /// 宽度或高度为 0
    InvalidSize { width: u32, height: u32 },
    /// 指定的刷新率为 0
    InvalidRefresh,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuleError::EmptyProcessName => write!(f, "进程名不能为空"),
            RuleError::InvalidSize { width, height } => {
                write!(f, "宽度与高度必须大于 0，当前为 {width}×{height}")
            }
            RuleError::InvalidRefresh => write!(f, "指定的刷新率必须大于 0"),
        }
    }
}

impl std::error::Error for RuleError {}

impl Rule {
    /// 创建一条规则并校验字段。
    pub fn new(
        process: impl Into<String>,
        width: u32,
        height: u32,
        refresh: RefreshPolicy,
    ) -> Result<Self, RuleError> {
        let rule = Rule {
            process: process.into(),
            width,
            height,
            refresh,
            enabled: true,
        };
        rule.validate()?;
        Ok(rule)
    }

    /// 校验规则的字段。
    pub fn validate(&self) -> Result<(), RuleError> {
        if self.process.trim().is_empty() {
            return Err(RuleError::EmptyProcessName);
        }
        if self.width == 0 || self.height == 0 {
            return Err(RuleError::InvalidSize {
                width: self.width,
                height: self.height,
            });
        }
        if self.refresh == RefreshPolicy::Fixed(0) {
            return Err(RuleError::InvalidRefresh);
        }
        Ok(())
    }

    /// 按刷新率策略得出目标刷新率。`current_refresh` 为桌面当前的刷新率。
    pub fn target_refresh(&self, current_refresh: u32) -> u32 {
        match self.refresh {
            RefreshPolicy::Match => current_refresh,
            RefreshPolicy::Fixed(value) => value,
        }
    }

    /// 判断桌面是否已经处于本条规则的目标显示模式。
    pub fn matches_mode(&self, mode: &DisplayMode) -> bool {
        let size_ok = mode.width == self.width && mode.height == self.height;
        let refresh_ok = match self.refresh {
            RefreshPolicy::Match => true,
            RefreshPolicy::Fixed(value) => refresh_matches(mode.refresh, value),
        };
        size_ok && refresh_ok
    }
}

/// 与规则无关的通用设置。
/// 新建配置或旧配置缺少该项时的开机自动启动设置。
fn default_autostart() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// 是否开机自动启动。默认开启：显示设置会写入注册表，异常断电后需要登录时自愈恢复原分辨率。
    #[serde(default = "default_autostart")]
    pub autostart: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            autostart: default_autostart(),
        }
    }
}

/// 规则表。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSet {
    /// 通用设置
    #[serde(default)]
    pub settings: Settings,
    /// 规则列表，多条规则同时命中时取靠前的一条
    pub rules: Vec<Rule>,
}

/// 读取或保存配置失败的原因。
#[derive(Debug)]
pub enum ConfigError {
    /// 文件读写失败
    Io(std::io::Error),
    /// 文件内容不是合法的配置
    Parse(toml::de::Error),
    /// 某条规则不合法
    Invalid(RuleError),
    /// 当前平台没有用户数据目录
    UnsupportedPlatform,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(err) => write!(f, "配置文件读写失败：{err}"),
            ConfigError::Parse(err) => write!(f, "配置文件格式错误：{err}"),
            ConfigError::Invalid(err) => write!(f, "配置内容不合法：{err}"),
            ConfigError::UnsupportedPlatform => write!(f, "当前平台不支持配置文件"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl ConfigError {
    /// 失败原因是否为配置文件不存在。
    pub fn is_not_found(&self) -> bool {
        matches!(self, ConfigError::Io(err) if err.kind() == std::io::ErrorKind::NotFound)
    }
}

/// 默认的配置文件路径。Windows 上为 `%APPDATA%\ResMatch\config.toml`。
pub fn default_config_path() -> Result<std::path::PathBuf, ConfigError> {
    crate::persist::app_data_dir()
        .map(|dir| dir.join("config.toml"))
        .map_err(|_| ConfigError::UnsupportedPlatform)
}

impl RuleSet {
    /// 用一组规则创建规则表，并校验每条规则。
    pub fn new(rules: Vec<Rule>) -> Result<Self, ConfigError> {
        let set = RuleSet {
            settings: Settings::default(),
            rules,
        };
        set.validate()?;
        Ok(set)
    }

    /// 从配置文件读取规则表。
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(ConfigError::Io)?;
        let set: RuleSet = toml::from_str(&text).map_err(ConfigError::Parse)?;
        set.validate()?;
        Ok(set)
    }

    /// 从配置文件读取规则表；文件不存在时返回一张空表。
    pub fn from_file_or_empty(path: &Path) -> Result<Self, ConfigError> {
        match RuleSet::from_file(path) {
            Ok(set) => Ok(set),
            Err(err) if err.is_not_found() => Ok(RuleSet::default()),
            Err(err) => Err(err),
        }
    }

    /// 把规则表写入配置文件。写入先落到临时文件，再替换目标文件，避免中断时留下残缺的配置。
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self).expect("规则表可以序列化为 TOML");
        write_atomically(path, text.as_bytes()).map_err(ConfigError::Io)
    }

    /// 校验表中的每条规则。
    pub fn validate(&self) -> Result<(), ConfigError> {
        for rule in &self.rules {
            rule.validate().map_err(ConfigError::Invalid)?;
        }
        Ok(())
    }

    /// 新增或替换一条规则。进程名相同（不区分大小写）的规则会被替换，并保留原来的位置。
    pub fn upsert(&mut self, rule: Rule) {
        match self
            .rules
            .iter_mut()
            .find(|item| item.process.eq_ignore_ascii_case(&rule.process))
        {
            Some(existing) => *existing = rule,
            None => self.rules.push(rule),
        }
    }

    /// 用新规则替换指定位置的规则。若新规则的进程名与列表中其它规则重复
    /// （不区分大小写），移除其它同名规则，保证同一进程只保留一条规则。
    /// 下标越界时返回 `false` 且不做任何修改。
    pub fn replace(&mut self, index: usize, rule: Rule) -> bool {
        if index >= self.rules.len() {
            return false;
        }
        let mut target = index;
        let mut cursor = 0;
        while cursor < self.rules.len() {
            if cursor != target
                && self.rules[cursor]
                    .process
                    .eq_ignore_ascii_case(&rule.process)
            {
                self.rules.remove(cursor);
                if cursor < target {
                    target -= 1;
                }
            } else {
                cursor += 1;
            }
        }
        self.rules[target] = rule;
        true
    }

    /// 删除进程名相同（不区分大小写）的规则，返回被删除的规则。
    pub fn remove(&mut self, process: &str) -> Option<Rule> {
        let index = self
            .rules
            .iter()
            .position(|item| item.process.eq_ignore_ascii_case(process))?;
        Some(self.rules.remove(index))
    }

    /// 按配置顺序返回第一条启用且命中的规则；进程比较不区分大小写。
    pub fn first_match<'a>(&'a self, processes: &ProcessTable) -> Option<&'a Rule> {
        self.rules
            .iter()
            .filter(|rule| rule.enabled)
            .find(|rule| processes.contains(&rule.process))
    }
}

#[cfg(test)]
mod tests {
    use super::{ConfigError, RefreshPolicy, Rule, RuleError, RuleSet};
    use crate::display::DisplayMode;
    use crate::process::ProcessTable;

    /// 指定刷新率的规则
    fn fixed_rule() -> Rule {
        Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Fixed(120)).expect("规则应合法")
    }

    #[test]
    fn 创建规则时校验字段() {
        assert!(Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).is_ok());
        assert_eq!(
            Rule::new("", 1920, 1200, RefreshPolicy::Match).unwrap_err(),
            RuleError::EmptyProcessName
        );
        assert_eq!(
            Rule::new("cs2.exe", 0, 1200, RefreshPolicy::Match).unwrap_err(),
            RuleError::InvalidSize {
                width: 0,
                height: 1200
            }
        );
        assert_eq!(
            Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Fixed(0)).unwrap_err(),
            RuleError::InvalidRefresh
        );
    }

    #[test]
    fn 解析命令行中的刷新率设置() {
        assert_eq!(RefreshPolicy::parse("match").unwrap(), RefreshPolicy::Match);
        assert_eq!(
            RefreshPolicy::parse("144").unwrap(),
            RefreshPolicy::Fixed(144)
        );
        assert!(RefreshPolicy::parse("0").is_err());
        assert!(RefreshPolicy::parse("auto").is_err());
    }

    #[test]
    fn 配置中的刷新率支持关键字与数值() {
        let config: RuleSet = toml::from_str(
            r#"
            [[rules]]
            process = "cs2.exe"
            width = 1920
            height = 1200

            [[rules]]
            process = "game.exe"
            width = 2560
            height = 1440
            refresh = 144
            "#,
        )
        .expect("配置应可解析");
        assert_eq!(config.rules[0].refresh, RefreshPolicy::Match);
        assert_eq!(config.rules[1].refresh, RefreshPolicy::Fixed(144));
    }

    #[test]
    fn 配置中的刷新率关键字不合法时解析失败() {
        let result: Result<RuleSet, _> = toml::from_str(
            r#"
            [[rules]]
            process = "cs2.exe"
            width = 1920
            height = 1200
            refresh = "auto"
            "#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn 配置文件读写往返一致() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("config.toml");
        let set = RuleSet::new(vec![
            Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).expect("规则应合法"),
            fixed_rule(),
        ])
        .expect("规则表应合法");

        set.save(&path).expect("应能写入配置文件");
        let loaded = RuleSet::from_file(&path).expect("应能读取配置文件");

        assert_eq!(loaded, set);
    }

    #[test]
    fn 配置文件不存在时返回读写错误() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let result = RuleSet::from_file(&dir.path().join("missing.toml"));
        assert!(matches!(result, Err(ConfigError::Io(_))));
    }

    #[test]
    fn 配置文件内容不合法时返回解析错误() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "not = valid [toml").expect("应能写入测试文件");
        assert!(matches!(
            RuleSet::from_file(&path),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn 配置中的规则不合法时返回校验错误() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[[rules]]\nprocess = \"cs2.exe\"\nwidth = 0\nheight = 1200\n",
        )
        .expect("应能写入测试文件");
        assert!(matches!(
            RuleSet::from_file(&path),
            Err(ConfigError::Invalid(_))
        ));
    }

    #[test]
    fn 判断桌面是否已处于目标显示模式() {
        let matched = Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).expect("规则应合法");
        assert!(matched.matches_mode(&DisplayMode {
            width: 1920,
            height: 1200,
            refresh: 60
        }));
        assert!(!matched.matches_mode(&DisplayMode {
            width: 2560,
            height: 1440,
            refresh: 60
        }));

        let fixed = fixed_rule();
        assert!(fixed.matches_mode(&DisplayMode {
            width: 1920,
            height: 1200,
            refresh: 120
        }));
        // 允许 1 Hz 的误差，兼容系统报告 119 或 121 的情况
        assert!(fixed.matches_mode(&DisplayMode {
            width: 1920,
            height: 1200,
            refresh: 119
        }));
        assert!(!fixed.matches_mode(&DisplayMode {
            width: 1920,
            height: 1200,
            refresh: 60
        }));
    }

    #[test]
    fn 按刷新率策略得出目标刷新率() {
        let matched = Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).expect("规则应合法");
        assert_eq!(matched.target_refresh(144), 144);
        assert_eq!(fixed_rule().target_refresh(144), 120);
    }

    fn process_table() -> ProcessTable {
        ProcessTable::capture().expect("应能采集进程列表")
    }

    /// 当前测试进程自身的进程名，用于构造一定会命中的规则。
    /// Windows 上进程名带有 `.exe` 后缀，其他平台没有。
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
    fn 规则命中时进程名不区分大小写() {
        let table = process_table();
        let name = own_process_name().to_uppercase();
        let set = RuleSet::new(vec![
            Rule::new(name, 1920, 1200, RefreshPolicy::Match).expect("规则应合法"),
        ])
        .expect("规则表应合法");

        assert!(set.first_match(&table).is_some());
    }

    #[test]
    fn 没有规则命中时不返回规则() {
        let table = process_table();
        let set = RuleSet::new(vec![
            Rule::new("resmatch-no-such-process-a.exe", 1, 1, RefreshPolicy::Match)
                .expect("规则应合法"),
            Rule::new("resmatch-no-such-process-b.exe", 2, 2, RefreshPolicy::Match)
                .expect("规则应合法"),
        ])
        .expect("规则表应合法");
        assert!(set.first_match(&table).is_none());
    }

    #[test]
    fn 多条规则命中时取靠前的一条() {
        let table = process_table();
        let name = own_process_name();
        let set = RuleSet::new(vec![
            Rule::new(&name, 1920, 1200, RefreshPolicy::Match).expect("规则应合法"),
            Rule::new(&name, 2560, 1440, RefreshPolicy::Match).expect("规则应合法"),
        ])
        .expect("规则表应合法");

        let matched = set.first_match(&table).expect("应命中规则");
        assert_eq!((matched.width, matched.height), (1920, 1200));
    }

    #[test]
    fn 配置中没有填写的字段取默认值() {
        let set: RuleSet = toml::from_str(
            r#"
            [[rules]]
            process = "cs2.exe"
            width = 1920
            height = 1200
            "#,
        )
        .expect("配置应可解析");
        assert_eq!(set.rules[0].refresh, RefreshPolicy::Match);
        assert!(set.rules[0].enabled);
    }

    #[test]
    fn 停用的规则不参与匹配() {
        let table = process_table();
        let name = own_process_name();
        let mut disabled = Rule::new(&name, 1920, 1200, RefreshPolicy::Match).expect("规则应合法");
        disabled.enabled = false;
        let set = RuleSet::new(vec![disabled]).expect("规则表应合法");

        assert!(set.first_match(&table).is_none());
    }

    #[test]
    fn 新增规则时同名规则被替换并保留位置() {
        let mut set = RuleSet::new(vec![
            Rule::new("a.exe", 1, 1, RefreshPolicy::Match).expect("规则应合法"),
            Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).expect("规则应合法"),
        ])
        .expect("规则表应合法");

        set.upsert(
            Rule::new("CS2.EXE", 2560, 1440, RefreshPolicy::Fixed(144)).expect("规则应合法"),
        );

        assert_eq!(set.rules.len(), 2);
        assert_eq!(set.rules[1].width, 2560);
        assert_eq!(set.rules[1].refresh, RefreshPolicy::Fixed(144));

        set.upsert(Rule::new("b.exe", 2, 2, RefreshPolicy::Match).expect("规则应合法"));
        assert_eq!(set.rules.len(), 3);
        assert_eq!(set.rules[2].process, "b.exe");
    }

    #[test]
    fn 替换规则时原位修改并去除其它同名规则() {
        let mut set = RuleSet::new(vec![
            Rule::new("a.exe", 1, 1, RefreshPolicy::Match).expect("规则应合法"),
            Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Fixed(120)).expect("规则应合法"),
            Rule::new("b.exe", 2, 2, RefreshPolicy::Match).expect("规则应合法"),
        ])
        .expect("规则表应合法");

        // 只改分辨率：位置、刷新率策略与启用状态保持不变
        let mut edited =
            Rule::new("cs2.exe", 2560, 1440, RefreshPolicy::Fixed(120)).expect("规则应合法");
        edited.enabled = false;
        assert!(set.replace(1, edited.clone()));
        assert_eq!(set.rules[1], edited);

        // 改成与其它规则同名的进程：移除其它同名规则，避免重复
        let renamed = Rule::new("B.EXE", 1280, 720, RefreshPolicy::Match).expect("规则应合法");
        assert!(set.replace(1, renamed.clone()));
        assert_eq!(set.rules.len(), 2);
        assert_eq!(set.rules[0].process, "a.exe");
        assert_eq!(set.rules[1], renamed);

        // 下标越界时不修改
        let extra = Rule::new("c.exe", 3, 3, RefreshPolicy::Match).expect("规则应合法");
        assert!(!set.replace(9, extra));
        assert_eq!(set.rules.len(), 2);
    }

    #[test]
    fn 删除规则时进程名不区分大小写() {
        let mut set = RuleSet::new(vec![
            Rule::new("cs2.exe", 1920, 1200, RefreshPolicy::Match).expect("规则应合法"),
        ])
        .expect("规则表应合法");

        let removed = set.remove("CS2.exe").expect("应删除规则");
        assert_eq!(removed.width, 1920);
        assert!(set.rules.is_empty());
        assert!(set.remove("cs2.exe").is_none());
    }

    #[test]
    fn 配置文件不存在时读取为空表() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let set = RuleSet::from_file_or_empty(&dir.path().join("missing.toml")).expect("不应报错");
        assert!(set.rules.is_empty());
    }

    #[test]
    fn 配置文件损坏时不会读取为空表() {
        let dir = tempfile::tempdir().expect("应能创建临时目录");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "not = valid [toml").expect("应能写入测试文件");
        assert!(RuleSet::from_file_or_empty(&path).is_err());
    }
}
