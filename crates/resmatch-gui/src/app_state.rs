//! 主窗口：采用左侧导航的多页面布局。
//!
//! 页面分为概览、规则、日志、设置四个，各自承担单一职责。
//! 本模块只负责界面渲染与用户操作，系统调用与状态机都在 `resmatch-core` 中。

use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Bounds, Context, DefiniteLength, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, FontWeight, GlobalElementId, InspectorElementId, IntoElement,
    KeyDownEvent, LayoutId, Length, ParentElement, Pixels, Point, Render,
    StatefulInteractiveElement, Style, Styled, UTF16Selection, Window, div, point, prelude::*, px,
    rgb, rgba, size,
};
use log::{error, info};

use resmatch_core::display::{Display, DisplayMode};
use resmatch_core::log as file_log;
use resmatch_core::monitor::{Monitor, State};
use resmatch_core::ops;
use resmatch_core::process::ProcessTable;
use resmatch_core::rules::{RefreshPolicy, Rule, RuleSet};

/// 界面中最多显示的日志条数。
const LOG_LINES: usize = 60;

/// 检测周期，单位为秒。
const TICK_INTERVAL: Duration = Duration::from_secs(1);

/// 已切换状态下的显示模式巡检周期，用于发现外部改动并同步系统持久桌面模式。
const ENFORCE_INTERVAL: Duration = Duration::from_millis(250);

/// 宽屏侧栏宽度。
const SIDEBAR_WIDTH_WIDE: f32 = 204.0;

/// 中等宽度时的侧栏宽度。
const SIDEBAR_WIDTH_MEDIUM: f32 = 168.0;

/// 窗口宽度断点：不小于该值为宽屏布局。
const BREAKPOINT_WIDE: f32 = 900.0;

/// 窗口宽度断点：不小于该值为中等布局，小于则为紧凑布局（顶部导航）。
const BREAKPOINT_MEDIUM: f32 = 700.0;

/// 响应式布局档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// 宽屏：左侧完整导航 + 多栏内容
    Wide,
    /// 中等：收窄侧栏，减少内边距
    Medium,
    /// 紧凑：导航移到顶部，内容单列
    Compact,
}

impl Layout {
    /// 根据窗口逻辑宽度选择布局档位。
    fn from_width(width: f32) -> Self {
        if width >= BREAKPOINT_WIDE {
            Layout::Wide
        } else if width >= BREAKPOINT_MEDIUM {
            Layout::Medium
        } else {
            Layout::Compact
        }
    }
}

/// 弹窗遮罩颜色（黑色，约 45% 不透明度）。
const OVERLAY: u32 = 0x00000073;

/// 浅色主题配色（黑白灰单色，zinc 色系）。
#[derive(Debug, Clone, Copy)]
struct Palette {
    /// 页面背景
    bg: u32,
    /// 侧栏背景
    sidebar: u32,
    /// 卡片背景
    card: u32,
    /// 主文字
    fg: u32,
    /// 次要文字
    muted_fg: u32,
    /// 弱化填充（开关轨道、标签背景）
    muted: u32,
    /// 边框
    border: u32,
    /// 主色（等同于前景色，用于主按钮与选中态）
    primary: u32,
    /// 主色上的文字
    primary_fg: u32,
    /// 悬停背景
    hover: u32,
    /// 主按钮悬停背景
    primary_hover: u32,
    /// 成功色（监听中状态）
    success: u32,
    /// 成功色悬停背景
    success_hover: u32,
    /// 成功色上的文字
    success_fg: u32,
    /// 成功色浅背景（徽章、状态圆点底色）
    success_soft: u32,
    /// 成功色浅边框
    success_border: u32,
    /// 成功色文字（浅背景上使用）
    success_text: u32,
}

impl Palette {
    /// 浅色主题。
    fn light() -> Self {
        Palette {
            bg: 0xfafafa,
            sidebar: 0xf4f4f5,
            card: 0xffffff,
            fg: 0x09090b,
            muted_fg: 0x71717a,
            muted: 0xf4f4f5,
            border: 0xe4e4e7,
            primary: 0x18181b,
            primary_fg: 0xfafafa,
            hover: 0xededef,
            primary_hover: 0x2f2f33,
            success: 0x16a34a,
            success_hover: 0x15803d,
            success_fg: 0xffffff,
            success_soft: 0xf0fdf4,
            success_border: 0xbbf7d0,
            success_text: 0x15803d,
        }
    }

    /// 深色主题。
    fn dark() -> Self {
        Palette {
            bg: 0x09090b,
            sidebar: 0x0c0c0f,
            card: 0x111114,
            fg: 0xfafafa,
            muted_fg: 0xa1a1aa,
            muted: 0x1c1c20,
            border: 0x27272a,
            primary: 0xfafafa,
            primary_fg: 0x18181b,
            hover: 0x27272a,
            primary_hover: 0xe4e4e7,
            success: 0x22c55e,
            success_hover: 0x16a34a,
            success_fg: 0x052e16,
            success_soft: 0x0d2a19,
            success_border: 0x166534,
            success_text: 0x4ade80,
        }
    }
}

/// 当前显示的页面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// 概览
    Overview,
    /// 规则
    Rules,
    /// 日志
    Logs,
    /// 设置
    Settings,
}

/// 按钮的视觉样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    /// 主要按钮：反色填充
    Primary,
    /// 描边按钮
    Outline,
    /// 成功按钮：绿色填充，用于监听状态
    Success,
    /// 文字按钮
    Ghost,
}

/// 添加规则向导所处的步骤。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardStep {
    /// 选择目标进程
    PickProcess,
    /// 选择目标分辨率
    PickSize,
}

/// 向导是新增规则还是编辑已有规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardMode {
    /// 新增规则
    Add,
    /// 编辑已有规则，值为规则在列表中的下标
    Edit(usize),
}

/// 添加或编辑规则的向导状态。
#[derive(Debug, Clone)]
struct Wizard {
    /// 新增还是编辑
    mode: WizardMode,
    /// 当前步骤
    step: WizardStep,
    /// 可供选择的进程名
    processes: Vec<String>,
    /// 进程搜索框中的内容（已提交的文本）
    query: String,
    /// 输入法正在组合、尚未提交的文本
    marked: String,
    /// 已选定的进程名
    process: String,
    /// 可供选择的分辨率（宽度、高度），从高到低排列
    sizes: Vec<(u32, u32)>,
}

impl Wizard {
    /// 搜索框当前显示的文本：已提交的查询加上输入法正在组合的内容。
    fn search_display(&self) -> String {
        format!("{}{}", self.query, self.marked)
    }
}

/// 主窗口的状态。
pub struct ResMatchApp {
    /// 监听状态机
    monitor: Monitor,
    /// 配置文件路径
    config_path: PathBuf,
    /// 状态文件路径
    state_path: PathBuf,
    /// 规则表
    rules: RuleSet,
    /// 当前桌面显示模式；读取失败时保存失败原因
    current_mode: Result<DisplayMode, String>,
    /// 当前命中的规则对应的进程名
    matched: Option<String>,
    /// 最近日志
    logs: Vec<String>,
    /// 添加规则向导；为空表示向导没有打开
    wizard: Option<Wizard>,
    /// 向导中进程搜索框的焦点句柄
    wizard_search: FocusHandle,
    /// 搜索框当前是否拥有焦点（用于显示输入光标）
    search_focused: bool,
    /// 显示在界面上的提示信息
    notice: Option<String>,
    /// 当前页面
    page: Page,
    /// 是否使用深色主题
    dark: bool,
    /// 自动纠正显示模式的限频与退避状态
    enforcement: ops::Enforcement,
    /// 当前布局档位（每次渲染按窗口宽度更新）
    layout: Layout,
    /// 窗口逻辑宽度
    viewport_width: f32,
    /// 窗口逻辑高度
    viewport_height: f32,
}

/// 保存主窗口实体的全局对象，供托盘菜单和全局热键调用。
pub struct ViewHandle(pub Entity<ResMatchApp>);

impl gpui::Global for ViewHandle {}

impl ResMatchApp {
    /// 创建主窗口，并启动周期检测。
    pub fn new(config_path: PathBuf, state_path: PathBuf, cx: &mut Context<Self>) -> Self {
        let rules = match RuleSet::from_file_or_empty(&config_path) {
            Ok(rules) => rules,
            Err(err) => {
                error!("读取配置文件失败，暂不使用任何规则：{err}");
                RuleSet::default()
            }
        };
        // 开机自动启动的登记项指向程序所在路径，程序被移动后需要重新登记
        if rules.settings.autostart {
            if let Err(err) = super::apply_autostart(true) {
                error!("恢复开机自动启动设置失败：{err}");
            }
        }
        let mut app = ResMatchApp {
            monitor: Monitor::new(),
            config_path,
            state_path,
            rules,
            current_mode: Err("尚未读取".to_string()),
            matched: None,
            logs: Vec::new(),
            wizard: None,
            wizard_search: cx.focus_handle(),
            search_focused: false,
            notice: None,
            page: Page::Overview,
            dark: false,
            enforcement: ops::Enforcement::new(),
            layout: Layout::Wide,
            viewport_width: 1040.0,
            viewport_height: 720.0,
        };

        // 启动自检：上次切换尚未恢复时立即处理
        match ProcessTable::capture() {
            Ok(processes) => {
                // 状态文件与备份都不可读时无法自动恢复，提示用户手动处理
                if let Err(err) = ops::self_heal(&mut app.monitor, &processes, &app.state_path) {
                    app.notice = Some(format!(
                        "启动自检未能完成：{err}。如桌面分辨率不正常，请手动调整或点击“立即恢复”。"
                    ));
                }
            }
            Err(err) => error!("采集进程列表失败，跳过启动自检：{err}"),
        }
        app.refresh_status();

        // 每秒执行一次检测周期
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK_INTERVAL).await;
                if this.update(cx, |app, cx| app.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // 已切换状态下以更高频率巡检显示模式，尽快纠正被外部改回的分辨率
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ENFORCE_INTERVAL).await;
                if this
                    .update(cx, |app, cx| app.enforce_display_mode(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        app
    }

    /// 主内容区左右内边距，随布局档位收缩。
    fn content_padding_x(&self) -> f32 {
        match self.layout {
            Layout::Wide => 32.0,
            Layout::Medium => 24.0,
            Layout::Compact => 16.0,
        }
    }

    /// 弹窗宽度：不超过 440，窗口较窄时留出两侧边距。
    fn dialog_width(&self) -> f32 {
        (self.viewport_width - 48.0).clamp(260.0, 440.0)
    }

    /// 当前主题配色。
    fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    /// 推进一个检测周期，并刷新界面与托盘上显示的状态。
    fn tick(&mut self, cx: &mut Context<Self>) {
        match ProcessTable::capture() {
            Ok(processes) => {
                ops::run_cycle(
                    &mut self.monitor,
                    &self.rules,
                    &processes,
                    &self.state_path,
                    &mut self.enforcement,
                );
                self.matched = self
                    .rules
                    .first_match(&processes)
                    .map(|rule| rule.process.clone());
            }
            // 采集失败时不推进状态机，避免把“无法检测”误判为“进程已经退出”
            Err(err) => error!("采集进程列表失败，本周期跳过检测：{err}"),
        }
        self.refresh_status();
        crate::tray::sync(cx, self.monitor.state(), self.monitor.restore_owed());
        cx.notify();
    }

    /// 高频巡检显示模式：已切换（或持久模式待同步）时发现外部改动，按限频规则纠正。
    fn enforce_display_mode(&mut self, cx: &mut Context<Self>) {
        if self.monitor.state() != State::Applied && !self.monitor.sync_pending() {
            // 不在纠正范围内：清空上一轮留下的限频与退避状态
            self.enforcement.reset();
            return;
        }
        let Some(process) = self.matched.as_deref() else {
            return;
        };
        let Some(rule) = self
            .rules
            .rules
            .iter()
            .find(|rule| rule.process == process)
            .cloned()
        else {
            return;
        };
        // 显示模式读取、限频判断与进程采集都由核心层完成：
        // 只有确实需要纠正且限频状态允许时才会采集进程列表，避免暂停或退避期间的高频开销
        if ops::enforce_applied(
            &mut self.monitor,
            &rule,
            &self.state_path,
            &mut self.enforcement,
            std::time::Instant::now(),
        ) {
            self.refresh_status();
            cx.notify();
        }
    }

    /// 重新读取桌面显示模式与最近日志。
    fn refresh_status(&mut self) {
        self.current_mode = Display::primary()
            .and_then(|display| display.current_mode())
            .map_err(|err| err.to_string());
        let logs = file_log::recent_logs();
        let start = logs.len().saturating_sub(LOG_LINES);
        self.logs = logs[start..].to_vec();
    }

    /// 暂停或继续。已切换状态下暂停时会先恢复桌面。
    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if self.monitor.state() == State::Paused {
            self.monitor.resume();
            info!("已继续监听");
        } else {
            ops::pause(&mut self.monitor, &self.state_path);
            info!("已暂停");
        }
        self.refresh_status();
        crate::tray::sync(cx, self.monitor.state(), self.monitor.restore_owed());
        cx.notify();
    }

    /// 立即恢复桌面分辨率并进入暂停状态，避免马上又被切换回去。
    pub fn restore_and_pause(&mut self, cx: &mut Context<Self>) {
        ops::pause(&mut self.monitor, &self.state_path);
        info!("已按手动恢复处理：恢复桌面分辨率并暂停");
        self.refresh_status();
        crate::tray::sync(cx, self.monitor.state(), self.monitor.restore_owed());
        cx.notify();
    }

    /// 工具退出前的处理：如果桌面已被切换，先恢复。
    pub fn shutdown(&mut self) {
        ops::shutdown(&mut self.monitor, &self.state_path);
    }

    /// 保存规则表到配置文件。
    fn save_rules(&mut self) {
        if let Err(err) = self.rules.save(&self.config_path) {
            error!("保存配置文件失败：{err}");
            self.notice = Some(format!("保存配置文件失败：{err}"));
        }
    }

    /// 打开添加规则向导，并列出当前运行的进程。
    fn open_wizard(&mut self) {
        match ProcessTable::capture() {
            Ok(processes) => {
                self.wizard = Some(Wizard {
                    mode: WizardMode::Add,
                    step: WizardStep::PickProcess,
                    processes: processes.names(),
                    query: String::new(),
                    marked: String::new(),
                    process: String::new(),
                    sizes: Vec::new(),
                });
            }
            Err(err) => self.notice = Some(format!("采集进程列表失败：{err}")),
        }
    }

    /// 打开编辑规则向导：沿用该规则的目标进程，从选择分辨率开始；可返回上一步改选进程。
    fn open_edit_wizard(&mut self, index: usize) {
        let Some(rule) = self.rules.rules.get(index).cloned() else {
            return;
        };
        let processes = match ProcessTable::capture() {
            Ok(processes) => processes.names(),
            Err(err) => {
                self.notice = Some(format!("采集进程列表失败：{err}"));
                return;
            }
        };
        let modes = match Display::primary().and_then(|display| display.available_modes()) {
            Ok(modes) => modes,
            Err(err) => {
                error!("读取显示器支持的分辨率失败：{err}");
                self.notice = Some(format!("读取显示器支持的分辨率失败：{err}"));
                return;
            }
        };
        let mut processes = processes;
        // 目标进程当前可能没有运行，仍需保留在列表中，便于确认或改选
        if !processes
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&rule.process))
        {
            processes.push(rule.process.clone());
            processes.sort_by_key(|name| name.to_lowercase());
        }
        self.wizard = Some(Wizard {
            mode: WizardMode::Edit(index),
            step: WizardStep::PickSize,
            processes,
            query: String::new(),
            marked: String::new(),
            process: rule.process,
            sizes: unique_sizes(&modes),
        });
    }

    /// 在向导中选定目标进程，进入选择分辨率的步骤。
    fn pick_process(&mut self, index: usize) {
        let Some(wizard) = self.wizard.as_mut() else {
            return;
        };
        let Some(process) = wizard.processes.get(index).cloned() else {
            return;
        };
        match Display::primary().and_then(|display| display.available_modes()) {
            Ok(modes) => {
                wizard.step = WizardStep::PickSize;
                wizard.process = process;
                wizard.sizes = unique_sizes(&modes);
            }
            Err(err) => {
                error!("读取显示器支持的分辨率失败：{err}");
                self.notice = Some(format!("读取显示器支持的分辨率失败：{err}"));
                self.wizard = None;
            }
        }
    }

    /// 在向导中选定目标分辨率，保存规则并关闭向导。
    fn pick_size(&mut self, index: usize) {
        let Some(wizard) = self.wizard.as_ref() else {
            return;
        };
        let Some(&(width, height)) = wizard.sizes.get(index) else {
            return;
        };
        let Some(wizard) = self.wizard.take() else {
            return;
        };
        match wizard.mode {
            WizardMode::Add => {
                match Rule::new(&wizard.process, width, height, RefreshPolicy::Match) {
                    Ok(rule) => {
                        info!(
                            "新增规则：{} → {}×{}",
                            rule.process, rule.width, rule.height
                        );
                        self.rules.upsert(rule);
                        self.save_rules();
                        self.notice = Some("规则已保存".to_string());
                    }
                    Err(err) => self.notice = Some(format!("规则不合法：{err}")),
                }
            }
            WizardMode::Edit(index) => {
                // 编辑时保留原来的刷新率策略与启用状态，用户可修改的只有进程与分辨率
                let (refresh, enabled) = match self.rules.rules.get(index) {
                    Some(rule) => (rule.refresh, rule.enabled),
                    None => (RefreshPolicy::Match, true),
                };
                match Rule::new(&wizard.process, width, height, refresh) {
                    Ok(mut rule) => {
                        rule.enabled = enabled;
                        let summary = format!("{} → {}×{}", rule.process, rule.width, rule.height);
                        if self.rules.replace(index, rule.clone()) {
                            info!("修改规则：{summary}");
                        } else {
                            self.rules.upsert(rule);
                        }
                        self.save_rules();
                        self.notice = Some("规则已保存".to_string());
                    }
                    Err(err) => self.notice = Some(format!("规则不合法：{err}")),
                }
            }
        }
    }

    /// 向导返回上一步：重新选择进程。
    fn wizard_back(&mut self) {
        if let Some(wizard) = self.wizard.as_mut() {
            wizard.step = WizardStep::PickProcess;
        }
    }

    /// 处理进程搜索框的按键：输入字符、退格删除、回车选定首个匹配项、Esc 清空或关闭。
    fn wizard_search_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let mut close = false;
        let mut pick = None;
        {
            let Some(wizard) = self.wizard.as_mut() else {
                return;
            };
            if wizard.step != WizardStep::PickProcess {
                return;
            }
            match keystroke.key.as_str() {
                // 普通字符与输入法组合内容经由文本输入通道进入搜索框，
                // 这里只处理控制键，避免同一个字符被插入两次
                "backspace" => {
                    if wizard.marked.is_empty() {
                        wizard.query.pop();
                    }
                }
                "escape" => {
                    if wizard.search_display().is_empty() {
                        close = true;
                    } else {
                        wizard.query.clear();
                        wizard.marked.clear();
                    }
                }
                "enter" => {
                    if !wizard.search_display().trim().is_empty() {
                        pick = filtered_processes(wizard).first().copied();
                    }
                }
                _ => {}
            }
        }
        if close {
            self.wizard = None;
        }
        if let Some(index) = pick {
            self.pick_process(index);
        }
        cx.notify();
    }

    /// 启用或停用一条规则。
    fn set_rule_enabled(&mut self, index: usize, enabled: bool) {
        if let Some(rule) = self.rules.rules.get_mut(index) {
            rule.enabled = enabled;
            info!(
                "规则 {} 已{}",
                rule.process,
                if enabled { "启用" } else { "停用" }
            );
            self.save_rules();
        }
    }

    /// 删除一条规则。
    fn remove_rule(&mut self, index: usize) {
        if let Some(rule) = self.rules.rules.get(index).map(|rule| rule.process.clone()) {
            if let Some(removed) = self.rules.remove(&rule) {
                info!("已删除规则：{}", removed.process);
            }
            self.save_rules();
        }
    }

    /// 开启或关闭开机自动启动，并保存设置。
    fn set_autostart(&mut self, enabled: bool) {
        match super::apply_autostart(enabled) {
            Ok(()) => {
                self.rules.settings.autostart = enabled;
                self.save_rules();
                info!("开机自动启动已{}", if enabled { "开启" } else { "关闭" });
            }
            Err(err) => {
                error!("设置开机自动启动失败：{err}");
                self.notice = Some(format!("设置开机自动启动失败：{err}"));
            }
        }
    }

    /// 状态标签的文字。
    fn status_text(&self) -> &'static str {
        match self.monitor.state() {
            State::Idle => "监听中",
            State::Applied => "已切换",
            State::Paused => "已暂停",
        }
    }

    /// 状态标题下方的说明文字。
    fn status_desc(&self) -> &'static str {
        match self.monitor.state() {
            State::Idle => "规则命中时自动切换桌面分辨率，进程退出后恢复",
            State::Applied => "目标进程正在运行，桌面分辨率已与规则保持一致",
            State::Paused => "暂停期间不会切换分辨率，点击“继续监听”恢复检测",
        }
    }

    /// 侧栏状态卡的说明文字。
    fn side_status_desc(&self) -> &'static str {
        match self.monitor.state() {
            State::Idle => "每秒检测一次进程，规则命中时自动切换",
            State::Applied => "已记录原分辨率，进程退出后自动恢复",
            State::Paused => "不检测进程，桌面保持当前设置",
        }
    }

    // ---------- 通用小部件 ----------

    /// 渲染一个按钮。
    fn render_button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<gpui::SharedString>,
        kind: ButtonKind,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let p = self.palette();
        let label: gpui::SharedString = label.into();
        let (bg, fg, border, hover_bg) = match kind {
            ButtonKind::Primary => (p.primary, p.primary_fg, p.primary, p.primary_hover),
            ButtonKind::Outline => (p.card, p.fg, p.border, p.hover),
            ButtonKind::Success => (p.success, p.success_fg, p.success, p.success_hover),
            ButtonKind::Ghost => (p.card, p.fg, p.card, p.hover),
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .h(px(32.0))
            .px(px(12.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(bg))
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(fg))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(hover_bg)))
            .on_click(cx.listener(move |this, _event, window, cx| on_click(this, window, cx)))
            .child(label)
    }

    /// 渲染一个开关。
    fn render_switch(
        &self,
        id: impl Into<ElementId>,
        checked: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let p = self.palette();
        let track_bg = if checked { p.primary } else { p.muted };
        let track_border = if checked { p.primary } else { p.border };
        let knob_bg = if checked { p.primary_fg } else { p.card };
        let track = div()
            .id(id)
            .flex()
            .items_center()
            .w(px(38.0))
            .h(px(22.0))
            .px(px(2.0))
            .flex_none()
            .rounded(px(999.0))
            .border_1()
            .border_color(rgb(track_border))
            .bg(rgb(track_bg))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| on_click(this, cx)))
            .child(div().size(px(16.0)).rounded(px(999.0)).bg(rgb(knob_bg)));
        if checked {
            track.justify_end()
        } else {
            track.justify_start()
        }
    }

    /// 渲染一个小标签。
    fn render_chip(&self, text: impl Into<gpui::SharedString>) -> gpui::Div {
        let p = self.palette();
        let text: gpui::SharedString = text.into();
        div()
            .flex()
            .items_center()
            .h(px(21.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.muted))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.fg))
            .child(text)
    }

    /// 渲染品牌图形：圆角深色底 + 四角取景框 + 水平双向箭头。
    ///
    /// 与 `tools/gen_icons.py` 生成的应用图标、托盘图形保持同一视觉。
    fn render_logo(&self, size: f32) -> gpui::Div {
        let p = self.palette();
        let inset = (size * 0.20).round();
        let len = (size * 0.26).round();
        let stroke = px((size * 0.075).max(1.5));
        let radius = px((size * 0.11).max(2.0));
        let corner = |top: bool, left: bool| -> gpui::Div {
            let mut c = div()
                .absolute()
                .w(px(len))
                .h(px(len))
                .border_color(rgb(p.primary_fg));
            if top {
                c = c.top(px(inset)).border_t(stroke);
            } else {
                c = c.bottom(px(inset)).border_b(stroke);
            }
            if left {
                c = c.left(px(inset)).border_l(stroke);
            } else {
                c = c.right(px(inset)).border_r(stroke);
            }
            match (top, left) {
                (true, true) => c.rounded_tl(radius),
                (true, false) => c.rounded_tr(radius),
                (false, true) => c.rounded_bl(radius),
                (false, false) => c.rounded_br(radius),
            }
        };

        div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .size(px(size))
            .rounded(px((size * 0.26).round()))
            .bg(rgb(p.primary))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((size * 0.46).round()))
                    .font_family("Segoe UI Symbol")
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(p.primary_fg))
                    .child("↔"),
            )
            .child(corner(true, true))
            .child(corner(true, false))
            .child(corner(false, true))
            .child(corner(false, false))
    }

    /// 渲染一个键盘按键样式的标签。
    fn render_kbd(&self, label: &str) -> gpui::Div {
        let p = self.palette();
        div()
            .flex()
            .items_center()
            .justify_center()
            .h(px(23.0))
            .px(px(7.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.muted))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .font_family("Consolas")
            .text_color(rgb(p.fg))
            .child(label.to_string())
    }

    /// 渲染一张卡片容器。
    fn card(&self) -> gpui::Div {
        let p = self.palette();
        div()
            .flex()
            .flex_col()
            .bg(rgb(p.card))
            .border_1()
            .border_color(rgb(p.border))
            .rounded(px(10.0))
            .shadow_xs()
    }

    /// 渲染页面标题与说明。
    fn page_head(&self, title: &str, desc: &str) -> gpui::Div {
        let p = self.palette();
        div()
            .flex()
            .items_start()
            .justify_between()
            .flex_wrap()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(220.0))
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb(p.muted_fg))
                            .line_height(px(20.0))
                            .child(desc.to_string()),
                    ),
            )
    }

    /// 渲染卡片标题区（标题 + 说明）。
    fn card_head(&self, title: &str, desc: &str) -> gpui::Div {
        let p = self.palette();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(20.0))
            .pt(px(18.0))
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(p.muted_fg))
                    .line_height(px(19.0))
                    .child(desc.to_string()),
            )
    }

    /// 渲染状态徽章。
    fn render_status_badge(&self) -> impl IntoElement {
        let p = self.palette();
        let state = self.monitor.state();
        let (bg, fg, border, dot) = match state {
            State::Idle => (p.success_soft, p.success_text, p.success_border, p.success),
            State::Applied => (p.primary, p.primary_fg, p.primary, p.primary_fg),
            State::Paused => (p.muted, p.muted_fg, p.muted, p.muted_fg),
        };
        div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .h(px(27.0))
            .px(px(11.0))
            .flex_none()
            .rounded(px(999.0))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(bg))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(fg))
            .child(div().size(px(7.0)).rounded(px(999.0)).bg(rgb(dot)))
            .child(self.status_text())
    }

    // ---------- 侧栏 ----------

    /// 渲染一个导航项。
    fn render_nav_item(
        &self,
        page: Page,
        label: &str,
        count: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let active = self.page == page;
        let item = div()
            .id(("nav", page as usize))
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(34.0))
            .px(px(10.0))
            .rounded(px(7.0))
            .border_1()
            .text_size(px(13.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.page = page;
                cx.notify();
            }))
            .child(div().flex_1().child(label.to_string()));
        let item = if active {
            item.bg(rgb(p.card))
                .border_color(rgb(p.border))
                .text_color(rgb(p.fg))
                .font_weight(FontWeight::SEMIBOLD)
                .shadow_xs()
        } else {
            let hover = p.hover;
            item.bg(rgb(p.sidebar))
                .border_color(rgb(p.sidebar))
                .text_color(rgb(p.muted_fg))
                .font_weight(FontWeight::MEDIUM)
                .hover(move |style| style.bg(rgb(hover)))
        };
        match count {
            Some(n) => item.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(18.0))
                    .px(px(6.0))
                    .rounded(px(999.0))
                    .bg(rgb(p.muted))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(p.muted_fg))
                    .child(n.to_string()),
            ),
            None => item,
        }
    }

    /// 渲染侧栏底部的状态卡。中等宽度下隐藏说明文字。
    fn render_side_status(&self) -> gpui::Div {
        let p = self.palette();
        let state = self.monitor.state();
        let (dot_bg, dot_border, label_color) = match state {
            State::Idle => (p.success, p.success, p.success_text),
            State::Applied => (p.fg, p.fg, p.fg),
            State::Paused => (p.card, p.muted_fg, p.muted_fg),
        };
        let desc = (self.layout == Layout::Wide).then(|| {
            div()
                .text_size(px(11.0))
                .line_height(px(15.0))
                .text_color(rgb(p.muted_fg))
                .child(self.side_status_desc())
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(10.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.card))
            .shadow_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .size(px(7.0))
                            .rounded(px(999.0))
                            .border_1()
                            .border_color(rgb(dot_border))
                            .bg(rgb(dot_bg)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(label_color))
                            .child(self.status_text()),
                    ),
            )
            .children(desc)
    }

    /// 渲染紧凑布局的顶部导航栏：品牌与状态一行，标签页一行。
    fn render_top_nav(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette();
        let mut tabs = div().flex().items_center().gap(px(6.0));
        for (page, label, count) in [
            (Page::Overview, "概览", None),
            (Page::Rules, "规则", Some(self.rules.rules.len())),
            (Page::Logs, "日志", None),
            (Page::Settings, "设置", None),
        ] {
            let active = self.page == page;
            let hover = p.hover;
            let text = match count {
                Some(n) => format!("{label} {n}"),
                None => label.to_string(),
            };
            let tab = div()
                .id(("top-nav", page as usize))
                .flex()
                .items_center()
                .justify_center()
                .h(px(32.0))
                .flex_1()
                .rounded(px(7.0))
                .border_1()
                .text_size(px(13.0))
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(hover)))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.page = page;
                    cx.notify();
                }))
                .child(text);
            let tab = if active {
                tab.bg(rgb(p.card))
                    .border_color(rgb(p.border))
                    .text_color(rgb(p.fg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .shadow_xs()
            } else {
                tab.bg(rgb(p.sidebar))
                    .border_color(rgb(p.sidebar))
                    .text_color(rgb(p.muted_fg))
                    .font_weight(FontWeight::MEDIUM)
            };
            tabs = tabs.child(tab);
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .bg(rgb(p.sidebar))
            .border_b_1()
            .border_color(rgb(p.border))
            .px(px(12.0))
            .py(px(10.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(self.render_logo(24.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("ResMatch"),
                            ),
                    )
                    .child(self.render_status_badge()),
            )
            .child(tabs)
    }

    /// 渲染侧栏。
    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette();
        let sidebar_width = if self.layout == Layout::Medium {
            SIDEBAR_WIDTH_MEDIUM
        } else {
            SIDEBAR_WIDTH_WIDE
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(sidebar_width))
            .h_full()
            .bg(rgb(p.sidebar))
            .border_r_1()
            .border_color(rgb(p.border))
            .px(px(12.0))
            .pt(px(14.0))
            .pb(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(6.0))
                    .pb(px(14.0))
                    .child(self.render_logo(30.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("ResMatch"),
                            )
                            .children((self.layout != Layout::Medium).then(|| {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(p.muted_fg))
                                    .child("分辨率自动匹配")
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(self.render_nav_item(Page::Overview, "概览", None, cx))
                    .child(self.render_nav_item(
                        Page::Rules,
                        "规则",
                        Some(self.rules.rules.len()),
                        cx,
                    ))
                    .child(self.render_nav_item(Page::Logs, "日志", None, cx))
                    .child(self.render_nav_item(Page::Settings, "设置", None, cx)),
            )
            .child(div().flex_1())
            .child(self.render_side_status())
    }

    // ---------- 概览页 ----------

    /// 渲染概览页中的三栏统计。
    ///
    /// 宽屏 3 列；中等宽度 2 列 + 1 列；紧凑布局 1 列纵向堆叠。
    fn render_overview_stats(&self) -> gpui::Div {
        let p = self.palette();
        let (mode_text, hz_text, mode_sub) = match &self.current_mode {
            Ok(mode) => (
                format!("{} × {}", mode.width, mode.height),
                format!("{} Hz", mode.refresh),
                format!(
                    "主显示器 · {} × {} @ {} Hz",
                    mode.width, mode.height, mode.refresh
                ),
            ),
            Err(err) => (
                "无法读取".to_string(),
                "—".to_string(),
                format!("无法读取：{err}"),
            ),
        };
        let matched_text = self.matched.clone().unwrap_or_else(|| "无".to_string());
        let matched_sub = if self.matched.is_some() {
            "目标进程运行中 · 桌面已按规则切换"
        } else if self.monitor.state() == State::Paused {
            "已暂停检测"
        } else {
            "当前没有目标进程在运行"
        };
        let (restore_title, restore_sub) = if self.monitor.restore_owed() {
            ("等待恢复", "已记录原分辨率，目标进程退出后自动恢复")
        } else if self.monitor.state() == State::Paused {
            ("桌面未被改动", "已暂停，桌面保持当前设置")
        } else {
            ("桌面未被改动", "切换前会记录原分辨率，退出后自动恢复")
        };

        let stat_label = |text: &str| {
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.muted_fg))
                .child(text.to_string())
        };
        let stat_sub = |text: String| {
            div()
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(rgb(p.muted_fg))
                .child(text)
        };
        let cell = |label: &str, value: gpui::Div, sub: String| -> gpui::Div {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(6.0))
                .p(px(16.0))
                .child(stat_label(label))
                .child(value)
                .child(stat_sub(sub))
        };

        let mode_value = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(mode_text),
            )
            .child(self.render_chip(hz_text));
        let matched_value = div()
            .text_size(px(16.0))
            .font_weight(FontWeight::SEMIBOLD)
            .font_family("Consolas")
            .child(matched_text);
        let restore_value = div()
            .text_size(px(15.5))
            .font_weight(FontWeight::SEMIBOLD)
            .child(restore_title);

        let first = cell("桌面显示模式", mode_value, mode_sub);
        let second = cell("命中的规则", matched_value, matched_sub.to_string());
        let third = cell("恢复状态", restore_value, restore_sub.to_string());

        let body = match self.layout {
            Layout::Wide => div()
                .flex()
                .child(first.border_r_1().border_color(rgb(p.border)))
                .child(second.border_r_1().border_color(rgb(p.border)))
                .child(third),
            Layout::Medium => div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .child(first.border_r_1().border_color(rgb(p.border)))
                        .child(second),
                )
                .child(third.border_t_1().border_color(rgb(p.border))),
            Layout::Compact => div()
                .flex()
                .flex_col()
                .child(first.border_b_1().border_color(rgb(p.border)))
                .child(second.border_b_1().border_color(rgb(p.border)))
                .child(third),
        };

        div()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(body)
    }

    /// 渲染概览页。
    fn render_overview(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette();
        let state = self.monitor.state();
        let (orb_bg, orb_border, orb_dot, heading_color) = match state {
            State::Idle => (p.success_soft, p.success_border, p.success, p.success_text),
            State::Applied => (p.primary, p.primary, p.primary_fg, p.fg),
            State::Paused => (p.muted, p.border, p.muted_fg, p.muted_fg),
        };
        let pause_label = if state == State::Paused {
            "继续监听"
        } else {
            "暂停监听"
        };

        let status_card = self
            .card()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(16.0))
                    .p(px(20.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_1()
                            .min_w(px(220.0))
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(44.0))
                                    .flex_none()
                                    .rounded(px(999.0))
                                    .border_1()
                                    .border_color(rgb(orb_border))
                                    .bg(rgb(orb_bg))
                                    .child(
                                        div().size(px(10.0)).rounded(px(999.0)).bg(rgb(orb_dot)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(20.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(heading_color))
                                            .child(self.status_text()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .line_height(px(18.0))
                                            .text_color(rgb(p.muted_fg))
                                            .child(self.status_desc()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(self.render_button(
                                "toggle-pause",
                                pause_label,
                                ButtonKind::Success,
                                cx,
                                |this, _window, cx| this.toggle_pause(cx),
                            ))
                            .child(self.render_button(
                                "restore",
                                "立即恢复",
                                ButtonKind::Outline,
                                cx,
                                |this, _window, cx| this.restore_and_pause(cx),
                            )),
                    ),
            )
            .child(self.render_overview_stats());

        // 最近活动：取最后 4 条日志，按时间倒序
        let mut activity = div()
            .flex()
            .flex_col()
            .px(px(20.0))
            .pt(px(6.0))
            .pb(px(10.0));
        let recent: Vec<&String> = self.logs.iter().rev().take(4).collect();
        if recent.is_empty() {
            activity = activity.child(
                div()
                    .py(px(16.0))
                    .text_size(px(12.5))
                    .text_color(rgb(p.muted_fg))
                    .child("暂无日志"),
            );
        }
        for line in recent {
            let (time, msg) = split_log_line(line);
            activity = activity.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.0))
                    .py(px(9.0))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .w(px(56.0))
                            .flex_none()
                            .font_family("Consolas")
                            .text_size(px(11.5))
                            .text_color(rgb(p.muted_fg))
                            .child(time),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .child(msg),
                    ),
            );
        }

        // 显示设置会写入注册表：未开启开机自启动时，异常断电后需要手动打开一次才会恢复原分辨率
        let autostart_hint = (!self.rules.settings.autostart).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.muted))
                .text_size(px(12.5))
                .line_height(px(18.0))
                .text_color(rgb(p.fg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child("未开启开机自动启动：游戏运行中若电脑异常断电或蓝屏，重启后桌面会停留在游戏分辨率，需要手动打开一次 ResMatch 才会恢复。可在“设置”中开启。"),
                )
        });

        let activity_card = self
            .card()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.0))
                    .child(self.card_head("最近活动", "最新的切换与恢复记录。"))
                    .child(div().pt(px(16.0)).pr(px(14.0)).child(self.render_button(
                        "goto-logs",
                        "全部日志 →",
                        ButtonKind::Ghost,
                        cx,
                        |this, _window, cx| {
                            this.page = Page::Logs;
                            cx.notify();
                        },
                    ))),
            )
            .child(activity);

        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(
                // 紧凑布局的顶部导航已显示状态，页头不再重复显示
                if self.layout == Layout::Compact {
                    self.page_head("概览", "查看当前监听状态与桌面显示模式。")
                } else {
                    self.page_head("概览", "查看当前监听状态与桌面显示模式。")
                        .child(self.render_status_badge())
                },
            )
            .child(status_card)
            .children(autostart_hint)
            .child(activity_card)
    }

    // ---------- 规则页 ----------

    /// 渲染规则列表中的一行。
    fn render_rule_row(&self, index: usize, rule: &Rule, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette();
        let refresh = match rule.refresh {
            RefreshPolicy::Match => "跟随桌面刷新率".to_string(),
            RefreshPolicy::Fixed(value) => format!("刷新率 {value} Hz"),
        };
        let meta = format!("{} × {}  ·  {refresh}", rule.width, rule.height);
        let name_color = if rule.enabled { p.fg } else { p.muted_fg };
        let icon_color = if rule.enabled { p.fg } else { p.muted_fg };
        let disabled_tag = if rule.enabled {
            div().hidden()
        } else {
            self.render_chip("已停用")
        };

        div()
            .flex()
            .items_center()
            .gap(px(14.0))
            .py(px(14.0))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(36.0))
                    .flex_none()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.muted))
                    .child(
                        div()
                            .size(px(12.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(rgb(icon_color)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .font_family("Consolas")
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(name_color))
                                    .child(rule.process.clone()),
                            )
                            .child(disabled_tag),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(p.muted_fg))
                            .child(meta),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.0))
                    .child(self.render_switch(
                        ("rule-toggle", index),
                        rule.enabled,
                        cx,
                        move |this, cx| {
                            let enabled = this
                                .rules
                                .rules
                                .get(index)
                                .map(|rule| !rule.enabled)
                                .unwrap_or(false);
                            this.set_rule_enabled(index, enabled);
                            cx.notify();
                        },
                    ))
                    .child(self.render_button(
                        ("rule-edit", index),
                        "编辑",
                        ButtonKind::Ghost,
                        cx,
                        move |this, _window, cx| {
                            this.notice = None;
                            this.open_edit_wizard(index);
                            cx.notify();
                        },
                    ))
                    .child(self.render_button(
                        ("rule-remove", index),
                        "删除",
                        ButtonKind::Ghost,
                        cx,
                        move |this, _window, cx| {
                            this.remove_rule(index);
                            cx.notify();
                        },
                    )),
            )
    }

    /// 渲染规则页。
    fn render_rules_page(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette();
        let mut list = div().flex().flex_col().px(px(20.0)).pt(px(6.0)).pb(px(6.0));
        if self.rules.rules.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .mt(px(12.0))
                    .mb(px(12.0))
                    .py(px(34.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(p.border))
                    .text_size(px(13.0))
                    .text_color(rgb(p.muted_fg))
                    .child("还没有规则。")
                    .child("点击右上角“添加规则”，从正在运行的进程中选择目标程序。"),
            );
        }
        for (index, rule) in self.rules.rules.iter().enumerate() {
            list = list.child(self.render_rule_row(index, rule, cx));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(
                self.page_head(
                    "规则",
                    "管理进程与目标分辨率的映射关系。同时命中多条时，使用列表中靠前的已启用规则。",
                )
                .child(self.render_button(
                    "rule-add",
                    "＋ 添加规则",
                    ButtonKind::Primary,
                    cx,
                    |this, window, cx| {
                        this.notice = None;
                        this.open_wizard();
                        // 打开后直接聚焦搜索框，可以立刻输入进程名
                        this.wizard_search.focus(window, cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                self.card().overflow_hidden().child(list).child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.0))
                        .px(px(20.0))
                        .py(px(13.0))
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.bg))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(p.muted_fg))
                                .child("规则保存在 %APPDATA%\\ResMatch\\config.toml"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(p.muted_fg))
                                .child("刷新率默认跟随桌面"),
                        ),
                ),
            )
    }

    // ---------- 日志页 ----------

    /// 渲染日志页。
    fn render_logs_page(&self) -> gpui::Div {
        let p = self.palette();
        // 日志卡片高度随窗口高度收缩，窄矮窗口里由外层滚动兜底
        let log_height = (self.viewport_height - 250.0).clamp(160.0, 440.0);
        let mut lines = div()
            .id("log-scroll")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .h(px(log_height))
            .overflow_y_scroll()
            .px(px(20.0))
            .py(px(12.0));
        if self.logs.is_empty() {
            lines = lines.child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(p.muted_fg))
                    .child("暂无日志"),
            );
        }
        for line in &self.logs {
            let (time, msg) = split_log_line(line);
            lines = lines.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(14.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .child(
                        div()
                            .w(px(60.0))
                            .flex_none()
                            .font_family("Consolas")
                            .text_size(px(12.0))
                            .line_height(px(19.0))
                            .text_color(rgb(p.muted_fg))
                            .child(time),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .font_family("Consolas")
                            .text_size(px(12.0))
                            .line_height(px(19.0))
                            .child(msg),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(
                self.page_head("日志", "记录最近 7 天的进程检测、分辨率切换与恢复事件。")
                    .child(self.render_chip("保留 7 天")),
            )
            .child(
                self.card()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .px(px(20.0))
                            .py(px(14.0))
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("日志输出"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(rgb(p.muted_fg))
                                            .child("实时"),
                                    ),
                            )
                            .child(self.render_chip(format!("共 {} 条", self.logs.len()))),
                    )
                    .child(lines),
            )
    }

    // ---------- 设置页 ----------

    /// 渲染设置页中的一行：标题、说明与右侧控件。
    fn render_setting_row(&self, title: &str, desc: &str, control: impl IntoElement) -> gpui::Div {
        let p = self.palette();
        div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(12.0))
            .py(px(13.0))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(180.0))
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(rgb(p.muted_fg))
                            .child(desc.to_string()),
                    ),
            )
            .child(control)
    }

    /// 渲染本地数据的一行：名称、说明与路径。
    fn render_path_row(&self, label: &str, desc: &str, path: &str) -> gpui::Div {
        let p = self.palette();
        div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.0))
            .py(px(11.0))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(140.0))
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(p.muted_fg))
                            .child(desc.to_string()),
                    ),
            )
            .child(
                div()
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.muted))
                    .font_family("Consolas")
                    .text_size(px(11.5))
                    .text_color(rgb(p.muted_fg))
                    .child(path.to_string()),
            )
    }

    /// 渲染设置页。
    fn render_settings_page(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = self.palette();
        let autostart = self.rules.settings.autostart;

        let appearance_card = self
            .card()
            .child(self.card_head("外观", "黑白单色主题，可随时切换明暗。"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(20.0))
                    .pt(px(10.0))
                    .pb(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(12.0))
                            .py(px(13.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(180.0))
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("深色模式"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb(p.muted_fg))
                                            .child("使用深色界面配色"),
                                    ),
                            )
                            .child(self.render_switch(
                                "theme-switch",
                                self.dark,
                                cx,
                                |this, cx| {
                                    this.dark = !this.dark;
                                    cx.notify();
                                },
                            )),
                    ),
            );

        let behavior_card = self
            .card()
            .child(self.card_head("启动与行为", "程序常驻后台，仅在托盘菜单中退出。"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(20.0))
                    .pt(px(10.0))
                    .pb(px(16.0))
                    .child(self.render_setting_row(
                        "开机自动启动",
                        "登录 Windows 后在后台启动并开始监听",
                        self.render_switch("autostart", autostart, cx, |this, cx| {
                            let enabled = !this.rules.settings.autostart;
                            this.set_autostart(enabled);
                            cx.notify();
                        }),
                    ))
                    .child(self.render_setting_row(
                        "关闭主窗口时",
                        "程序继续在后台运行，不中断监听",
                        self.render_chip("后台运行"),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(12.0))
                            .pt(px(13.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(180.0))
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("单实例"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(rgb(p.muted_fg))
                                            .child("同一时间只允许一个 ResMatch 实例运行"),
                                    ),
                            )
                            .child(self.render_chip("已启用")),
                    ),
            );

        let hotkey_card = self
            .card()
            .child(self.card_head("全局热键", "在任意界面下可用，立即恢复分辨率并暂停监听。"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.0))
                    .px(px(20.0))
                    .pt(px(12.0))
                    .pb(px(18.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(180.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("恢复分辨率并暂停"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(p.muted_fg))
                                    .child("切换后用于快速回到桌面原分辨率"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(self.render_kbd("Ctrl"))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(p.muted_fg))
                                    .child("+"),
                            )
                            .child(self.render_kbd("Alt"))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(p.muted_fg))
                                    .child("+"),
                            )
                            .child(self.render_kbd("R")),
                    ),
            );

        let data_card = self
            .card()
            .child(self.card_head("本地数据", "所有配置与记录都保存在本机，不访问网络。"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(20.0))
                    .pt(px(10.0))
                    .pb(px(14.0))
                    .child(self.render_path_row(
                        "配置文件",
                        "规则与开关设置",
                        "%APPDATA%\\ResMatch\\config.toml",
                    ))
                    .child(self.render_path_row(
                        "状态文件",
                        "尚未恢复的显示模式记录",
                        "%APPDATA%\\ResMatch\\state.json",
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.0))
                            .pt(px(11.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("日志目录"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(p.muted_fg))
                                            .child("按天写入，保留最近 7 天"),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .bg(rgb(p.muted))
                                    .font_family("Consolas")
                                    .text_size(px(11.5))
                                    .text_color(rgb(p.muted_fg))
                                    .child("%APPDATA%\\ResMatch\\logs\\"),
                            ),
                    ),
            );

        let about_card = self.card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(12.0))
                .p(px(18.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_1()
                        .min_w(px(220.0))
                        .gap(px(12.0))
                        .child(self.render_logo(34.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("ResMatch"),
                                )
                                .child(
                                    div().text_size(px(12.0)).text_color(rgb(p.muted_fg)).child(
                                        "按进程自动切换屏幕分辨率 · 不访问网络，不上传任何数据",
                                    ),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(self.render_chip("v0.1.0"))
                        .child(self.render_chip("Windows 10/11")),
                ),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(self.page_head("设置", "启动行为、快捷键与本地数据位置。"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .w_full()
                    .max_w(px(660.0))
                    .child(appearance_card)
                    .child(behavior_card)
                    .child(hotkey_card)
                    .child(data_card)
                    .child(about_card),
            )
    }

    // ---------- 提示条与弹窗 ----------

    /// 渲染操作反馈提示条。
    fn render_notice(&self) -> Option<gpui::Div> {
        let notice = self.notice.as_ref()?;
        let p = self.palette();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.muted))
                .text_size(px(12.5))
                .text_color(rgb(p.fg))
                .child(notice.clone()),
        )
    }

    /// 渲染添加或编辑规则弹窗。
    fn render_wizard(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let wizard = self.wizard.as_ref()?;
        let p = self.palette();

        let title = match wizard.mode {
            WizardMode::Add => "添加规则",
            WizardMode::Edit(_) => "编辑规则",
        };
        let (hint, step1_active, step2_active) = match (wizard.mode, wizard.step) {
            (WizardMode::Add, WizardStep::PickProcess) => {
                ("第一步：选择要监听的目标进程".to_string(), true, false)
            }
            (WizardMode::Add, WizardStep::PickSize) => {
                ("第二步：选择目标分辨率".to_string(), false, true)
            }
            (WizardMode::Edit(_), WizardStep::PickProcess) => {
                ("第一步：选择目标进程".to_string(), true, false)
            }
            (WizardMode::Edit(_), WizardStep::PickSize) => (
                format!("第二步：为 {} 选择目标分辨率", wizard.process),
                false,
                true,
            ),
        };
        let step_dot = |number: &str, active: bool| {
            let (bg, fg, border) = if active {
                (p.primary, p.primary_fg, p.primary)
            } else {
                (p.card, p.muted_fg, p.border)
            };
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.0))
                .rounded(px(999.0))
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(bg))
                .text_size(px(11.0))
                .text_color(rgb(fg))
                .child(number.to_string())
        };
        let step_label = |text: &str, active: bool| {
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if active { p.fg } else { p.muted_fg }))
                .child(text.to_string())
        };
        let steps = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .mb(px(14.0))
            .child(step_dot("1", step1_active))
            .child(step_label("选择进程", step1_active))
            .child(div().w(px(20.0)).h(px(1.0)).bg(rgb(p.border)))
            .child(step_dot("2", step2_active))
            .child(step_label("选择分辨率", step2_active));

        // 进程搜索框：按进程名过滤列表，直接聚焦后即可输入
        let search_box = if wizard.step == WizardStep::PickProcess {
            let placeholder = "搜索进程名，例如 cs2";
            let display = wizard.search_display();
            let (search_text, search_color) = if display.is_empty() {
                (placeholder.to_string(), p.muted_fg)
            } else {
                (display, p.fg)
            };
            let caret_color = p.fg;
            Some(
                div()
                    .id("wizard-search")
                    .relative()
                    .track_focus(&self.wizard_search)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                        this.wizard_search_key(event, cx);
                    }))
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.wizard_search.focus(window, cx);
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .h(px(34.0))
                    .px(px(10.0))
                    .mb(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(if self.search_focused { p.fg } else { p.border }))
                    .bg(rgb(p.bg))
                    .text_size(px(12.5))
                    .text_color(rgb(search_color))
                    .child(search_text)
                    .child(if self.search_focused {
                        div()
                            .w(px(1.5))
                            .h(px(15.0))
                            .flex_none()
                            .bg(rgb(caret_color))
                    } else {
                        div().hidden()
                    })
                    // 文本输入桥接元素：把本视图注册为输入处理器，接收普通字符与输入法组合内容
                    .child(div().absolute().top_0().left_0().size_full().child(
                        WizardSearchInput {
                            entity: cx.entity(),
                            focus: self.wizard_search.clone(),
                        },
                    )),
            )
        } else {
            None
        };

        // 列表最大高度随窗口高度收缩；第一步多出搜索框，预留高度相应加大
        let extra_height = if search_box.is_some() { 46.0 } else { 0.0 };
        let list_max_height = (self.viewport_height - 300.0 - extra_height).clamp(120.0, 230.0);
        let mut list = div()
            .id("wizard-list")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(5.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(rgb(p.border))
            .max_h(px(list_max_height))
            .overflow_y_scroll();
        match wizard.step {
            WizardStep::PickProcess => {
                let editing = matches!(wizard.mode, WizardMode::Edit(_));
                let filtered = filtered_processes(wizard);
                if wizard.processes.is_empty() {
                    list = list.child(
                        div()
                            .py(px(16.0))
                            .w_full()
                            .text_center()
                            .text_size(px(12.5))
                            .text_color(rgb(p.muted_fg))
                            .child("没有找到正在运行的进程"),
                    );
                } else if filtered.is_empty() {
                    list = list.child(
                        div()
                            .py(px(16.0))
                            .w_full()
                            .text_center()
                            .text_size(px(12.5))
                            .text_color(rgb(p.muted_fg))
                            .child(format!(
                                "没有与“{}”匹配的进程",
                                wizard.search_display().trim()
                            )),
                    );
                }
                for index in filtered {
                    let name = &wizard.processes[index];
                    let selected = editing && name.eq_ignore_ascii_case(&wizard.process);
                    let hover = p.hover;
                    let row = div()
                        .id(("wizard-process", index))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgb(hover)))
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.pick_process(index);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .font_family("Consolas")
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(name.clone()),
                                        )
                                        .child(if selected {
                                            self.render_chip("当前")
                                        } else {
                                            div().hidden()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(p.muted_fg))
                                        .child("正在运行"),
                                ),
                        );
                    list = list.child(if selected { row.bg(rgb(p.muted)) } else { row });
                }
            }
            WizardStep::PickSize => {
                let current = match wizard.mode {
                    WizardMode::Edit(index) => self.rules.rules.get(index),
                    WizardMode::Add => None,
                };
                for (index, &(width, height)) in wizard.sizes.iter().enumerate() {
                    let selected =
                        current.is_some_and(|rule| rule.width == width && rule.height == height);
                    let hover = p.hover;
                    let row = div()
                        .id(("wizard-size", index))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgb(hover)))
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.pick_size(index);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .font_family("Consolas")
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(format!("{width} × {height}")),
                                        )
                                        .child(if selected {
                                            self.render_chip("当前")
                                        } else {
                                            div().hidden()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(p.muted_fg))
                                        .child("刷新率跟随桌面"),
                                ),
                        );
                    list = list.child(if selected { row.bg(rgb(p.muted)) } else { row });
                }
            }
        }
        let list_area = {
            let mut area = div().flex().flex_col();
            if let Some(search_box) = search_box {
                area = area.child(search_box);
            }
            area.child(list)
        };

        let mut footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(22.0))
            .pt(px(14.0))
            .pb(px(18.0));
        if wizard.step == WizardStep::PickSize {
            footer = footer.child(self.render_button(
                "wizard-back",
                "上一步",
                ButtonKind::Ghost,
                cx,
                |this, window, cx| {
                    this.wizard_back();
                    this.wizard_search.focus(window, cx);
                    cx.notify();
                },
            ));
        }
        footer = footer.child(div().flex_1()).child(self.render_button(
            "wizard-cancel",
            "取消",
            ButtonKind::Outline,
            cx,
            |this, _window, cx| {
                this.wizard = None;
                cx.notify();
            },
        ));

        let dialog = div()
            .flex()
            .flex_col()
            .w(px(self.dialog_width()))
            .bg(rgb(p.card))
            .border_1()
            .border_color(rgb(p.border))
            .rounded(px(12.0))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.0))
                    .px(px(22.0))
                    .pt(px(20.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(rgb(p.muted_fg))
                                    .child(hint),
                            ),
                    )
                    .child(self.render_button(
                        "wizard-close",
                        "关闭",
                        ButtonKind::Ghost,
                        cx,
                        |this, _window, cx| {
                            this.wizard = None;
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(22.0))
                    .pt(px(16.0))
                    .child(steps)
                    .child(list_area),
            )
            .child(footer);

        Some(
            div()
                .id("wizard-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(OVERLAY))
                .occlude()
                .child(dialog),
        )
    }
}

impl Render for ResMatchApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();

        // 按窗口逻辑尺寸选择布局档位，窗口缩放时自动重排
        let viewport = window.viewport_size();
        self.viewport_width = viewport.width.as_f32();
        self.viewport_height = viewport.height.as_f32();
        self.layout = Layout::from_width(self.viewport_width);
        self.search_focused = self.wizard_search.is_focused(window);

        let mut main = div()
            .id("main-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .px(px(self.content_padding_x()))
            .pt(px(if self.layout == Layout::Compact {
                18.0
            } else {
                26.0
            }))
            .pb(px(32.0))
            .gap(px(if self.layout == Layout::Compact {
                16.0
            } else {
                20.0
            }));
        if let Some(notice) = self.render_notice() {
            main = main.child(notice);
        }
        let page = match self.page {
            Page::Overview => self.render_overview(cx),
            Page::Rules => self.render_rules_page(cx),
            Page::Logs => self.render_logs_page(),
            Page::Settings => self.render_settings_page(cx),
        };
        main = main.child(page);

        // 根容器裁掉任何溢出内容，避免控件半截露在窗口外
        let mut root = div()
            .id("root")
            .relative()
            .flex()
            .size_full()
            .overflow_hidden()
            .bg(rgb(p.bg))
            .text_color(rgb(p.fg))
            .font_family("Microsoft YaHei UI");
        root = if self.layout == Layout::Compact {
            root.flex_col().child(self.render_top_nav(cx)).child(main)
        } else {
            root.child(self.render_sidebar(cx)).child(main)
        };
        if let Some(overlay) = self.render_wizard(cx) {
            root = root.child(overlay);
        }
        root
    }
}

/// 搜索框的输入桥接元素：不负责绘制，只在绘制阶段向窗口登记文本输入处理器。
///
/// 普通字符（WM_CHAR）与输入法组合内容（WM_IME_COMPOSITION）都会经由
/// `EntityInputHandler` 进入视图，而不是走按键监听。
struct WizardSearchInput {
    entity: Entity<ResMatchApp>,
    focus: FocusHandle,
}

impl Element for WizardSearchInput {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let fill = Length::Definite(DefiniteLength::Fraction(1.0));
        let style = Style {
            size: size(fill.clone(), fill),
            ..Default::default()
        };
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.handle_input(
            &self.focus,
            ElementInputHandler::new(bounds, self.entity.clone()),
            cx,
        );
    }
}

impl EntityInputHandler for ResMatchApp {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.wizard.as_ref().map(Wizard::search_display)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let start = range.start.min(utf16.len());
        let end = range.end.clamp(start, utf16.len());
        *adjusted_range = Some(start..end);
        Some(String::from_utf16_lossy(&utf16[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .wizard
            .as_ref()
            .map(|wizard| wizard.search_display().encode_utf16().count())?;
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let wizard = self.wizard.as_ref()?;
        if wizard.marked.is_empty() {
            return None;
        }
        let start = wizard.query.encode_utf16().count();
        Some(start..start + wizard.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(wizard) = self.wizard.as_mut() {
            if !wizard.marked.is_empty() {
                wizard.marked.clear();
                cx.notify();
            }
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(wizard) = self.wizard.as_mut() {
            wizard.query.push_str(text);
            wizard.marked.clear();
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(wizard) = self.wizard.as_mut() {
            wizard.marked = new_text.to_string();
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let chars = self
            .wizard
            .as_ref()
            .map(|wizard| wizard.search_display().chars().count())
            .unwrap_or(0);
        // 按每字符约 7 像素估算光标位置，仅用于定位输入法候选窗
        let x = element_bounds.origin.x + px(10.0 + chars as f32 * 7.0);
        Some(Bounds {
            origin: point(x, element_bounds.origin.y + px(9.0)),
            size: size(px(1.0), px(16.0)),
        })
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// 按搜索词过滤向导中的进程列表，返回命中的条目在 `processes` 中的下标。
///
/// 搜索词去除首尾空白后按不区分大小写的子串匹配；搜索词为空时返回全部进程。
fn filtered_processes(wizard: &Wizard) -> Vec<usize> {
    let query = wizard.search_display().trim().to_lowercase();
    wizard
        .processes
        .iter()
        .enumerate()
        .filter(|(_, name)| query.is_empty() || name.to_lowercase().contains(&query))
        .map(|(index, _)| index)
        .collect()
}

/// 把显示模式列表整理为从高到低排列、不重复的分辨率列表。
fn unique_sizes(modes: &[DisplayMode]) -> Vec<(u32, u32)> {
    let mut sizes: Vec<(u32, u32)> = modes.iter().map(|mode| (mode.width, mode.height)).collect();
    sizes.sort_unstable_by_key(|&(width, height)| std::cmp::Reverse((width, height)));
    sizes.dedup();
    sizes
}

/// 把日志行拆为“时间”和“内容”两段。
///
/// 日志格式为 `[HH:MM:SS LEVEL target] 内容`；不符合该格式时时间留空，
/// 内容原样返回。
fn split_log_line(line: &str) -> (String, String) {
    if let Some(rest) = line.strip_prefix('[') {
        if let Some((head, body)) = rest.split_once("] ") {
            // 日志头为“日期 时间 级别 目标”，时间取形如 HH:MM:SS 的那一段
            let time = head
                .split_whitespace()
                .find(|part| part.matches(':').count() == 2)
                .unwrap_or("");
            return (time.to_string(), body.to_string());
        }
    }
    (String::new(), line.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        Layout, Wizard, WizardMode, WizardStep, filtered_processes, split_log_line, unique_sizes,
    };
    use resmatch_core::display::DisplayMode;

    /// 构造用于测试进程过滤的向导。
    fn wizard_with_processes(query: &str) -> Wizard {
        Wizard {
            mode: WizardMode::Add,
            step: WizardStep::PickProcess,
            processes: vec![
                "chrome.exe".to_string(),
                "cs2.exe".to_string(),
                "explorer.exe".to_string(),
                "steam.exe".to_string(),
            ],
            query: query.to_string(),
            marked: String::new(),
            process: String::new(),
            sizes: Vec::new(),
        }
    }

    #[test]
    fn 进程搜索按名称子串匹配且不区分大小写() {
        assert_eq!(
            filtered_processes(&wizard_with_processes("")),
            vec![0, 1, 2, 3]
        );
        assert_eq!(filtered_processes(&wizard_with_processes("CS")), vec![1]);
        assert_eq!(
            filtered_processes(&wizard_with_processes("  steam ")),
            vec![3]
        );
        assert_eq!(
            filtered_processes(&wizard_with_processes(".exe")),
            vec![0, 1, 2, 3]
        );
        assert!(filtered_processes(&wizard_with_processes("不存在")).is_empty());
    }

    #[test]
    fn 分辨率列表去重并从高到低排列() {
        let modes = [
            DisplayMode {
                width: 1920,
                height: 1200,
                refresh: 60,
            },
            DisplayMode {
                width: 2560,
                height: 1440,
                refresh: 144,
            },
            DisplayMode {
                width: 1920,
                height: 1200,
                refresh: 144,
            },
            DisplayMode {
                width: 2560,
                height: 1440,
                refresh: 60,
            },
        ];
        assert_eq!(unique_sizes(&modes), vec![(2560, 1440), (1920, 1200)]);
    }

    #[test]
    fn 布局档位按窗口宽度划分() {
        assert_eq!(Layout::from_width(1040.0), Layout::Wide);
        assert_eq!(Layout::from_width(900.0), Layout::Wide);
        assert_eq!(Layout::from_width(899.0), Layout::Medium);
        assert_eq!(Layout::from_width(700.0), Layout::Medium);
        assert_eq!(Layout::from_width(699.0), Layout::Compact);
    }

    #[test]
    fn 拆分日志行时取出时间与内容() {
        let (time, msg) = split_log_line("[2026-12-23 20:18:02 INFO resmatch] 程序已启动");
        assert_eq!(time, "20:18:02");
        assert_eq!(msg, "程序已启动");
    }

    #[test]
    fn 不符合格式的日志原样作为内容() {
        let (time, msg) = split_log_line("纯文本日志");
        assert_eq!(time, "");
        assert_eq!(msg, "纯文本日志");
    }
}
