//! 系统托盘与全局热键。
//!
//! 托盘图标和菜单对象保存在全局对象 [`DesktopIntegration`] 中，程序运行期间一直保持存活，
//! 否则托盘图标会消失。托盘、菜单与热键的事件通过各自的事件通道送出，由 [`poll_events`]
//! 周期性地取出并分发。

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{App, Global};
use log::warn;
use muda::accelerator::{Accelerator, Code as MudaCode, Modifiers as MudaModifiers};
use muda::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use resmatch_core::monitor::State;

use crate::window_ctl;

/// 托盘图标的边长，单位为像素。
const ICON_SIZE: u32 = 32;

/// 托盘图形蒙版（32×32 单通道透明度），由 `tools/gen_icons.py` 生成。
///
/// 图形为「四角取景框 + 水平双向箭头」，按状态着色后生成托盘图标。
const TRAY_ALPHA: &[u8] = include_bytes!("../assets/tray-alpha.bin");

/// 托盘图标在各种状态下的颜色（与界面状态色对应）。
const COLOR_IDLE: [u8; 3] = [0x22, 0xc5, 0x5e];
const COLOR_APPLIED: [u8; 3] = [0xf5, 0x9e, 0x0b];
const COLOR_PAUSED: [u8; 3] = [0x9c, 0xa3, 0xaf];

/// 保存托盘与热键对象的全局状态。
pub struct DesktopIntegration {
    /// 托盘图标
    tray: TrayIcon,
    /// 托盘菜单整体，需要保持存活
    _menu: Menu,
    /// “暂停 / 继续”菜单项
    toggle_item: MenuItem,
    /// “立即恢复分辨率”菜单项
    restore_item: MenuItem,
    /// 全局热键管理器，需要保持存活
    _hotkeys: GlobalHotKeyManager,
    /// 上一次同步到托盘的状态，状态没有变化时不重复更新
    synced: std::cell::Cell<(State, bool)>,
}

impl Global for DesktopIntegration {}

/// 生成“恢复分辨率并暂停”的全局热键：Ctrl+Alt+R。
fn restore_hotkey() -> HotKey {
    HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyR)
}

/// 按指定颜色把图形蒙版填充为 RGBA 像素数据。
fn icon_rgba(color: [u8; 3]) -> Vec<u8> {
    let capacity = (ICON_SIZE * ICON_SIZE * 4) as usize;
    debug_assert_eq!(TRAY_ALPHA.len() * 4, capacity);
    let mut rgba = Vec::with_capacity(capacity);
    for &alpha in TRAY_ALPHA {
        rgba.extend_from_slice(&[color[0], color[1], color[2], alpha]);
    }
    rgba
}

/// 生成指定颜色的托盘图标。
fn make_icon(color: [u8; 3]) -> Icon {
    let rgba = icon_rgba(color);
    Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).expect("图标数据应符合要求")
}

/// 按监听状态取得托盘提示文字。
fn tooltip(state: State) -> String {
    match state {
        State::Idle => "ResMatch：监听中",
        State::Applied => "ResMatch：已切换分辨率",
        State::Paused => "ResMatch：已暂停",
    }
    .to_string()
}

/// 按监听状态取得托盘图标的颜色。
fn icon_color(state: State) -> [u8; 3] {
    match state {
        State::Idle => COLOR_IDLE,
        State::Applied => COLOR_APPLIED,
        State::Paused => COLOR_PAUSED,
    }
}

/// 创建托盘图标、托盘菜单，并注册全局热键。
pub fn setup() -> Result<DesktopIntegration, String> {
    let show_item = MenuItem::with_id("show", "显示主窗口", true, None::<Accelerator>);
    let toggle_item = MenuItem::with_id("toggle", "暂停", true, None::<Accelerator>);
    let restore_item = MenuItem::with_id(
        "restore",
        "立即恢复分辨率",
        true,
        Some(Accelerator::new(
            MudaModifiers::CONTROL | MudaModifiers::ALT,
            MudaCode::KeyR,
        )),
    );
    let quit_item = MenuItem::with_id("quit", "退出", true, None::<Accelerator>);
    let menu = Menu::with_items(&[
        &show_item,
        &toggle_item,
        &restore_item,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ])
    .map_err(|err| format!("创建托盘菜单失败：{err}"))?;

    let tray = TrayIconBuilder::new()
        .with_icon(make_icon(COLOR_IDLE))
        .with_tooltip(tooltip(State::Idle))
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|err| format!("创建托盘图标失败：{err}"))?;

    let hotkeys = GlobalHotKeyManager::new().map_err(|err| format!("初始化全局热键失败：{err}"))?;
    hotkeys
        .register(restore_hotkey())
        .map_err(|err| format!("注册全局热键 Ctrl+Alt+R 失败：{err}"))?;

    Ok(DesktopIntegration {
        tray,
        _menu: menu,
        toggle_item,
        restore_item,
        _hotkeys: hotkeys,
        synced: std::cell::Cell::new((State::Idle, false)),
    })
}

/// 把监听状态同步到托盘图标、提示文字和菜单项。
pub fn sync(cx: &App, state: State, restore_owed: bool) {
    let Some(integration) = cx.try_global::<DesktopIntegration>() else {
        return;
    };
    if integration.synced.get() == (state, restore_owed) {
        return;
    }
    integration.synced.set((state, restore_owed));
    if let Err(err) = integration
        .tray
        .set_icon(Some(make_icon(icon_color(state))))
    {
        warn!("更新托盘图标失败：{err}");
    }
    if let Err(err) = integration.tray.set_tooltip(Some(tooltip(state))) {
        warn!("更新托盘提示文字失败：{err}");
    }
    integration.toggle_item.set_text(match state {
        State::Paused => "继续",
        _ => "暂停",
    });
    integration.restore_item.set_enabled(restore_owed);
}

/// 取出托盘、菜单与全局热键的事件并逐个处理。
pub fn poll_events(cx: &mut App) {
    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
        // 左键单击托盘图标时显示主窗口
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            window_ctl::show_window(cx);
        }
    }

    while let Ok(event) = muda::MenuEvent::receiver().try_recv() {
        match event.id().as_ref() {
            "show" => window_ctl::show_window(cx),
            "toggle" => crate::toggle_pause(cx),
            "restore" => crate::restore_and_pause(cx),
            "quit" => crate::quit(cx),
            _ => {}
        }
    }

    while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
        if event.state == HotKeyState::Pressed {
            crate::restore_and_pause(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COLOR_APPLIED, COLOR_IDLE, COLOR_PAUSED, ICON_SIZE, icon_color, icon_rgba, tooltip,
    };
    use resmatch_core::monitor::State;

    #[test]
    fn 托盘图标按图形蒙版着色且边缘透明() {
        let pixels = icon_rgba(COLOR_IDLE);
        assert_eq!(pixels.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        // 中心像素完全不透明
        let center = ((ICON_SIZE / 2 * ICON_SIZE + ICON_SIZE / 2) * 4) as usize;
        assert_eq!(
            &pixels[center..center + 4],
            &[COLOR_IDLE[0], COLOR_IDLE[1], COLOR_IDLE[2], 255]
        );
        // 左上角像素完全透明
        assert_eq!(pixels[3], 0);
    }

    #[test]
    fn 三种状态对应不同的图标颜色与提示文字() {
        assert_eq!(icon_color(State::Idle), COLOR_IDLE);
        assert_eq!(icon_color(State::Applied), COLOR_APPLIED);
        assert_eq!(icon_color(State::Paused), COLOR_PAUSED);
        assert!(tooltip(State::Paused).contains("已暂停"));
    }
}
