//! ResMatch 桌面程序：按进程自动切换屏幕分辨率。
//!
//! 程序启动后在系统托盘显示图标，并打开主窗口。关闭主窗口时程序继续在后台运行，
//! 只有通过托盘菜单的“退出”才会结束程序；退出前如果桌面已被切换，会先恢复。

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app_state;
mod tray;
mod window_ctl;

use std::path::PathBuf;

use auto_launch::AutoLaunchBuilder;
use gpui::prelude::*;
use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use log::{error, info};

use app_state::{ResMatchApp, ViewHandle};
use resmatch_core::instance;
use resmatch_core::log as file_log;
use resmatch_core::{persist, rules};

/// 日志文件保留的天数。
const LOG_RETENTION_DAYS: u32 = 7;

/// 取出托盘与热键事件的间隔。
const EVENT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

fn main() {
    init_logging();

    // 同一时间只允许一个实例运行
    let lock_path = instance::default_lock_path()
        .unwrap_or_else(|err| fail(format!("无法确定锁文件路径：{err}")));
    let _lock = instance::acquire(&lock_path).unwrap_or_else(|err| fail(err.to_string()));

    let config_path = rules::default_config_path()
        .unwrap_or_else(|err| fail(format!("无法确定配置文件路径：{err}")));
    let state_path = persist::default_state_path()
        .unwrap_or_else(|err| fail(format!("无法确定状态文件路径：{err}")));

    gpui_platform::application().run(move |cx: &mut App| start(cx, config_path, state_path));
}

/// 初始化日志：按天写入应用数据目录下的日志文件。
///
/// Windows 下程序没有控制台，日志只写入文件；其他平台同时输出到标准错误，便于调试。
fn init_logging() {
    let log_dir = persist::app_data_dir().ok().map(|dir| dir.join("logs"));
    let config = file_log::LogConfig {
        log_dir,
        console: !cfg!(windows),
        retention_days: LOG_RETENTION_DAYS,
    };
    if let Err(err) = file_log::init(config) {
        eprintln!("{err}，日志输出到标准错误");
    }
}

/// 启动失败时提示用户并退出。
fn fail(message: String) -> ! {
    error!("{message}");
    log::logger().flush();
    show_error(&message);
    std::process::exit(2)
}

/// 弹出系统对话框显示错误信息。
fn show_error(message: &str) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::HSTRING;

        let text = HSTRING::from(message);
        let title = HSTRING::from("ResMatch");
        // SAFETY: 字符串参数由 HSTRING 保证有效，其余参数为常量。
        unsafe {
            MessageBoxW(None, &text, &title, MB_OK | MB_ICONERROR);
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("错误：{message}");
    }
}

/// 开启或关闭开机自动启动。
fn apply_autostart(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| format!("无法取得程序路径：{err}"))?;
    let launcher = AutoLaunchBuilder::new()
        .set_app_name("ResMatch")
        .set_app_path(exe.to_string_lossy().as_ref())
        .build()
        .map_err(|err| format!("初始化开机自动启动失败：{err}"))?;
    if enabled {
        launcher.enable().map_err(|err| format!("开启失败：{err}"))
    } else {
        launcher.disable().map_err(|err| format!("关闭失败：{err}"))
    }
}

/// 对主窗口的状态执行一次操作。
fn with_app(cx: &mut App, action: impl FnOnce(&mut ResMatchApp, &mut Context<ResMatchApp>)) {
    let Some(view) = cx.try_global::<ViewHandle>().map(|handle| handle.0.clone()) else {
        return;
    };
    view.update(cx, |app, cx| action(app, cx));
}

/// 暂停或继续监听。
fn toggle_pause(cx: &mut App) {
    with_app(cx, |app, cx| app.toggle_pause(cx));
}

/// 恢复桌面分辨率并进入暂停状态。
fn restore_and_pause(cx: &mut App) {
    with_app(cx, |app, cx| app.restore_and_pause(cx));
}

/// 退出程序。退出前如果桌面已被切换，先恢复。
fn quit(cx: &mut App) {
    info!("正在退出");
    with_app(cx, |app, _| app.shutdown());
    log::logger().flush();
    cx.quit();
}

/// 创建托盘、主窗口，并启动事件轮询。
fn start(cx: &mut App, config_path: PathBuf, state_path: PathBuf) {
    match tray::setup() {
        Ok(integration) => cx.set_global(integration),
        Err(err) => error!("托盘或全局热键不可用，相关功能无法使用：{err}"),
    }

    let view = cx.new(|cx| ResMatchApp::new(config_path, state_path, cx));
    cx.set_global(ViewHandle(view.clone()));

    let bounds = Bounds::centered(None, size(px(1040.0), px(720.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("ResMatch".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        // 关闭窗口时只隐藏，不退出程序
        window.on_window_should_close(cx, |window, cx| {
            window_ctl::hide_one(window, cx);
            false
        });
        view.clone()
    })
    .detach_and_log_err(cx);

    // 周期性地取出托盘、菜单与全局热键的事件
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(EVENT_POLL_INTERVAL).await;
            cx.update(tray::poll_events);
        }
    })
    .detach();

    info!("程序已启动");
    cx.activate(true);
}
