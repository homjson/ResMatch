//! ResMatch 命令行程序：按进程自动切换屏幕分辨率。
//!
//! 直接运行（不带子命令）时进入监听：
//!
//! ```text
//! resmatch-cli                                               # 使用配置文件中的规则
//! resmatch-cli --process cs2.exe --width 1920 --height 1200  # 临时指定一条规则，不读取配置文件
//! ```
//!
//! 规则管理：
//!
//! ```text
//! resmatch-cli add --process cs2.exe --width 1920 --height 1200
//! resmatch-cli list
//! resmatch-cli remove --process cs2.exe
//! ```
//!
//! 监听过程中每秒检测一次规则表中的进程。检测到时把桌面切换为对应的分辨率，
//! 目标进程退出后恢复原分辨率。按 Ctrl+C 结束程序时，如果桌面已被切换，会先恢复再退出。

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use log::{error, info, warn};
use resmatch_core::instance;
use resmatch_core::monitor::Monitor;
use resmatch_core::process::ProcessTable;
use resmatch_core::rules::{self, RefreshPolicy, Rule, RuleSet};
use resmatch_core::{log as file_log, ops, persist};

/// 日志文件保留的天数。
const LOG_RETENTION_DAYS: u32 = 7;

/// 命令行参数。
#[derive(Debug, Parser)]
#[command(name = "resmatch-cli", version, about = "按进程自动切换屏幕分辨率")]
struct Cli {
    #[command(flatten)]
    run: RunArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

/// 监听模式的参数。
#[derive(Debug, Args)]
struct RunArgs {
    /// 临时指定的目标进程名，例如 cs2.exe。与 --width、--height 同时填写时不读取配置文件
    #[arg(long, requires = "width", requires = "height")]
    process: Option<String>,

    /// 目标宽度
    #[arg(long, requires = "process")]
    width: Option<u32>,

    /// 目标高度
    #[arg(long, requires = "process")]
    height: Option<u32>,

    /// 刷新率：match 表示跟随桌面当前刷新率，也可以填写具体数值
    #[arg(long, default_value = "match")]
    refresh: String,

    /// 配置文件路径，默认位于 %APPDATA%\ResMatch\config.toml
    #[arg(long)]
    config: Option<PathBuf>,

    /// 检测间隔，单位为秒
    #[arg(long, default_value_t = 1)]
    interval: u64,

    /// 状态文件路径，默认位于 %APPDATA%\ResMatch\state.json
    #[arg(long)]
    state_file: Option<PathBuf>,
}

/// 规则管理子命令。
#[derive(Debug, Subcommand)]
enum Command {
    /// 新增一条规则；进程名相同的规则会被替换
    Add {
        /// 目标进程名，例如 cs2.exe
        #[arg(long)]
        process: String,

        /// 目标宽度
        #[arg(long)]
        width: u32,

        /// 目标高度
        #[arg(long)]
        height: u32,

        /// 刷新率：match 表示跟随桌面当前刷新率，也可以填写具体数值
        #[arg(long, default_value = "match")]
        refresh: String,

        /// 配置文件路径，默认位于 %APPDATA%\ResMatch\config.toml
        #[arg(long)]
        config: Option<PathBuf>,
    },

    /// 列出配置文件中的全部规则
    List {
        /// 配置文件路径，默认位于 %APPDATA%\ResMatch\config.toml
        #[arg(long)]
        config: Option<PathBuf>,
    },

    /// 删除一条规则
    Remove {
        /// 目标进程名
        #[arg(long)]
        process: String,

        /// 配置文件路径，默认位于 %APPDATA%\ResMatch\config.toml
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

/// 主循环需要响应的信号。
#[derive(Debug)]
enum Signal {
    /// 用户按下了 Ctrl+C，要求退出程序
    Exit,
}

/// 参数不合法时输出原因并以错误码 2 退出。
///
/// 直接写入标准错误而不经过日志，因为规则管理子命令运行时日志尚未初始化。
fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("错误：{message}");
    log::logger().flush();
    std::process::exit(2)
}

/// 解析刷新率参数。
fn parse_refresh(text: &str) -> RefreshPolicy {
    RefreshPolicy::parse(text).unwrap_or_else(|reason| fail(format!("参数不合法：{reason}")))
}

/// 由进程名、宽高和刷新率组成一条规则。
fn build_rule(process: &str, width: u32, height: u32, refresh: &str) -> Rule {
    let refresh = parse_refresh(refresh);
    Rule::new(process, width, height, refresh)
        .unwrap_or_else(|err| fail(format!("参数不合法：{err}")))
}

/// 确定配置文件路径：优先使用命令行指定的路径。
fn config_path(override_path: Option<PathBuf>) -> PathBuf {
    override_path.unwrap_or_else(|| rules::default_config_path().unwrap_or_else(|err| fail(err)))
}

/// 读取配置文件；文件不存在时得到一张空表。
fn load_config(path: &PathBuf) -> RuleSet {
    RuleSet::from_file_or_empty(path).unwrap_or_else(|err| fail(err))
}

/// 规则的刷新率文案。
fn refresh_text(policy: RefreshPolicy) -> String {
    match policy {
        RefreshPolicy::Match => "跟随桌面".to_string(),
        RefreshPolicy::Fixed(value) => format!("{value} Hz"),
    }
}

/// 初始化日志：输出到控制台，并在应用数据目录下按天写入日志文件。
fn init_logging() {
    let log_dir = persist::app_data_dir().ok().map(|dir| dir.join("logs"));
    let config = file_log::LogConfig {
        log_dir,
        console: true,
        retention_days: LOG_RETENTION_DAYS,
    };
    if let Err(err) = file_log::init(config) {
        // 日志初始化失败不应阻止程序运行，此时日志只输出到控制台
        eprintln!("{err}，日志仅输出到控制台");
    }
}

/// Windows 控制台默认使用本地代码页，这里改为 UTF-8，保证中文日志正常显示。
#[cfg(windows)]
fn init_console() {
    use windows::Win32::System::Console::SetConsoleOutputCP;

    // SAFETY: 仅设置控制台输出代码页，不涉及指针参数。
    if let Err(err) = unsafe { SetConsoleOutputCP(65001) } {
        warn!("设置控制台编码失败，中文日志可能显示异常：{err}");
    }
}

#[cfg(not(windows))]
fn init_console() {}

/// 确定监听使用的规则表：命令行指定了进程时只用这一条规则，否则读取配置文件。
fn load_rules(run: &RunArgs) -> RuleSet {
    match (&run.process, run.width, run.height) {
        (Some(process), Some(width), Some(height)) => {
            let rule = build_rule(process, width, height, &run.refresh);
            info!("使用命令行指定的规则，不读取配置文件");
            RuleSet::new(vec![rule]).unwrap_or_else(|err| fail(err))
        }
        _ => {
            let path = config_path(run.config.clone());
            let set = load_config(&path);
            if set.rules.is_empty() {
                fail(format!(
                    "配置文件 {} 中没有规则，请先执行 resmatch-cli add --process <进程名> --width <宽度> --height <高度> 添加规则",
                    path.display()
                ));
            }
            info!("已从 {} 读取 {} 条规则", path.display(), set.rules.len());
            set
        }
    }
}

/// 执行新增规则子命令。
fn run_add(process: String, width: u32, height: u32, refresh: String, config: Option<PathBuf>) {
    let rule = build_rule(&process, width, height, &refresh);
    let path = config_path(config);
    let mut set = load_config(&path);
    set.upsert(rule.clone());
    if let Err(err) = set.save(&path) {
        fail(err);
    }
    println!(
        "已保存规则 {} → {}×{}，配置文件：{}",
        rule.process,
        rule.width,
        rule.height,
        path.display()
    );
}

/// 执行列出规则子命令。
fn run_list(config: Option<PathBuf>) {
    let path = config_path(config);
    let set = load_config(&path);
    if set.rules.is_empty() {
        println!("配置文件 {} 中没有规则", path.display());
        return;
    }
    println!("配置文件 {}：", path.display());
    for (index, rule) in set.rules.iter().enumerate() {
        let state = if rule.enabled { "启用" } else { "停用" };
        println!(
            "{}. {} → {}×{}，刷新率 {}，{}",
            index + 1,
            rule.process,
            rule.width,
            rule.height,
            refresh_text(rule.refresh),
            state
        );
    }
}

/// 执行删除规则子命令。
fn run_remove(process: &str, config: Option<PathBuf>) {
    let path = config_path(config);
    let mut set = load_config(&path);
    match set.remove(process) {
        Some(rule) => {
            if let Err(err) = set.save(&path) {
                fail(err);
            }
            println!("已删除规则 {}，配置文件：{}", rule.process, path.display());
        }
        None => fail(format!(
            "配置文件 {} 中没有进程 {} 对应的规则",
            path.display(),
            process
        )),
    }
}

/// 监听模式：检测目标进程并切换、恢复桌面分辨率。
fn run(run: RunArgs) {
    let rules = load_rules(&run);
    let state_path = match run.state_file {
        Some(path) => path,
        None => persist::default_state_path()
            .unwrap_or_else(|err| fail(format!("无法确定状态文件路径：{err}"))),
    };

    // Ctrl+C 通过通道通知主循环，由主循环在恢复桌面后再退出
    let (sender, receiver) = mpsc::channel::<Signal>();
    if let Err(err) = ctrlc::set_handler(move || {
        let _ = sender.send(Signal::Exit);
    }) {
        warn!("无法监听 Ctrl+C，结束时桌面可能无法自动恢复：{err}");
    }

    for rule in &rules.rules {
        info!(
            "规则：进程 {} → {}×{}，刷新率 {}，{}",
            rule.process,
            rule.width,
            rule.height,
            refresh_text(rule.refresh),
            if rule.enabled { "启用" } else { "停用" }
        );
    }
    info!("状态文件：{}", state_path.display());
    info!("开始监听");

    let mut monitor = Monitor::new();
    match ProcessTable::capture() {
        Ok(processes) => ops::self_heal(&mut monitor, &processes, &state_path),
        Err(err) => error!("采集进程列表失败，跳过启动自检：{err}"),
    }

    let interval = Duration::from_secs(run.interval.max(1));
    loop {
        match ProcessTable::capture() {
            Ok(processes) => ops::run_cycle(&mut monitor, &rules, &processes, &state_path),
            // 采集失败时不推进状态机，避免把“无法检测”误判为“进程已经退出”
            Err(err) => error!("采集进程列表失败，本周期跳过检测：{err}"),
        }

        let exit = match receiver.recv_timeout(interval) {
            Ok(Signal::Exit) | Err(mpsc::RecvTimeoutError::Disconnected) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
        };
        if exit {
            break;
        }
    }

    info!("正在退出");
    ops::shutdown(&mut monitor, &state_path);
    log::logger().flush();
}

fn main() {
    let cli = Cli::parse();
    init_console();

    match cli.command {
        Some(Command::Add {
            process,
            width,
            height,
            refresh,
            config,
        }) => {
            run_add(process, width, height, refresh, config);
        }
        Some(Command::List { config }) => run_list(config),
        Some(Command::Remove { process, config }) => run_remove(&process, config),
        None => {
            init_logging();

            // 同一时间只允许一个实例监听，避免多个实例相互覆盖桌面分辨率
            let lock_path = instance::default_lock_path().unwrap_or_else(|err| fail(err));
            let _lock = match instance::acquire(&lock_path) {
                Ok(lock) => lock,
                Err(err) => {
                    error!("{err}");
                    log::logger().flush();
                    std::process::exit(3);
                }
            };

            run(cli.run);
        }
    }
}
