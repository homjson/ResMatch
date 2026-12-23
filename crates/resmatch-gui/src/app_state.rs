//! 主窗口：显示当前状态、桌面显示模式、命中的规则、规则列表、设置与最近日志。

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Context, ElementId, Entity, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled, Window, div, prelude::*, px, rgb,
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

const BG: u32 = 0x1b1d23;
const PANEL: u32 = 0x262930;
const BORDER: u32 = 0x353941;
const TEXT: u32 = 0xe8e8ea;
const MUTED: u32 = 0x9aa0ab;
const ACCENT: u32 = 0x3d8bfd;
const GREEN: u32 = 0x4caf50;
const ORANGE: u32 = 0xf59e0b;
const GRAY: u32 = 0x8e8e93;
const RED: u32 = 0xef5350;

/// 添加规则向导所处的步骤。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardStep {
    /// 选择目标进程
    PickProcess,
    /// 选择目标分辨率
    PickSize,
}

/// 添加规则的向导状态。
#[derive(Debug, Clone)]
struct Wizard {
    /// 当前步骤
    step: WizardStep,
    /// 可供选择的进程名
    processes: Vec<String>,
    /// 已选定的进程名
    process: String,
    /// 可供选择的分辨率（宽度、高度），从高到低排列
    sizes: Vec<(u32, u32)>,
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
    /// 显示在界面上的提示信息
    notice: Option<String>,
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
            notice: None,
        };

        // 启动自检：上次切换尚未恢复时立即处理
        match ProcessTable::capture() {
            Ok(processes) => ops::self_heal(&mut app.monitor, &processes, &app.state_path),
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

        app
    }

    /// 推进一个检测周期，并刷新界面与托盘上显示的状态。
    fn tick(&mut self, cx: &mut Context<Self>) {
        match ProcessTable::capture() {
            Ok(processes) => {
                ops::run_cycle(&mut self.monitor, &self.rules, &processes, &self.state_path);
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
                    step: WizardStep::PickProcess,
                    processes: processes.names(),
                    process: String::new(),
                    sizes: Vec::new(),
                });
            }
            Err(err) => self.notice = Some(format!("采集进程列表失败：{err}")),
        }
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
        let Some(wizard) = self.wizard.take() else {
            return;
        };
        let Some(&(width, height)) = wizard.sizes.get(index) else {
            return;
        };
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

    /// 状态标签的颜色。
    fn status_color(&self) -> u32 {
        match self.monitor.state() {
            State::Idle => GREEN,
            State::Applied => ORANGE,
            State::Paused => GRAY,
        }
    }

    /// 渲染状态标签。
    fn render_status_pill(&self) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(rgb(self.status_color()))
            .text_color(rgb(0xffffff))
            .text_sm()
            .child(self.status_text().to_string())
    }

    /// 渲染一行“名称：取值”形式的信息。
    fn render_info(&self, label: &str, value: impl Into<gpui::SharedString>) -> impl IntoElement {
        div()
            .flex()
            .gap_2()
            .text_sm()
            .child(
                div()
                    .w(px(96.0))
                    .text_color(rgb(MUTED))
                    .child(label.to_string()),
            )
            .child(div().flex_1().child(value.into()))
    }

    /// 渲染一块带标题的内容区域。
    fn render_section(&self, title: &str) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .child(div().text_base().child(title.to_string()))
    }

    /// 渲染一个按钮。
    fn render_button(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        color: u32,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(color))
            .text_color(rgb(0xffffff))
            .text_sm()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(lighten(color))))
            .on_click(cx.listener(move |this, _event, _window, cx| on_click(this, cx)))
            .child(label.to_string())
    }

    /// 渲染添加规则向导。
    fn render_wizard(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let wizard = self.wizard.as_ref()?;

        let mut list = div()
            .id("wizard-list")
            .flex()
            .flex_col()
            .gap_1()
            .overflow_y_scroll()
            .max_h(px(200.0));
        match wizard.step {
            WizardStep::PickProcess => {
                if wizard.processes.is_empty() {
                    list = list.child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("没有找到正在运行的进程"),
                    );
                }
                for (index, name) in wizard.processes.iter().enumerate() {
                    list = list.child(
                        div()
                            .id(("wizard-process", index))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(BORDER)))
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.pick_process(index);
                                cx.notify();
                            }))
                            .child(name.clone()),
                    );
                }
            }
            WizardStep::PickSize => {
                for (index, &(width, height)) in wizard.sizes.iter().enumerate() {
                    list = list.child(
                        div()
                            .id(("wizard-size", index))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(BORDER)))
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.pick_size(index);
                                cx.notify();
                            }))
                            .child(format!("{width}×{height}")),
                    );
                }
            }
        }

        let hint = match wizard.step {
            WizardStep::PickProcess => "第一步：点击选择目标进程",
            WizardStep::PickSize => "第二步：点击选择目标分辨率",
        };
        Some(
            self.render_section("添加规则")
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(hint.to_string()),
                )
                .child(list)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.render_button(
                            "wizard-refresh",
                            "刷新进程列表",
                            ACCENT,
                            cx,
                            |this, cx| {
                                this.open_wizard();
                                cx.notify();
                            },
                        ))
                        .child(self.render_button(
                            "wizard-cancel",
                            "取消",
                            GRAY,
                            cx,
                            |this, cx| {
                                this.wizard = None;
                                cx.notify();
                            },
                        )),
                ),
        )
    }

    /// 渲染规则列表。
    fn render_rules(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut section = self.render_section("规则");
        if self.rules.rules.is_empty() {
            section = section.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("还没有规则。点击“添加规则”，从正在运行的进程中选择目标程序。"),
            );
        }
        for (index, rule) in self.rules.rules.iter().enumerate() {
            let refresh = match rule.refresh {
                RefreshPolicy::Match => "跟随桌面刷新率".to_string(),
                RefreshPolicy::Fixed(value) => format!("刷新率 {value} Hz"),
            };
            let state_label = if rule.enabled { "停用" } else { "启用" };
            let row = div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .child(div().text_sm().child(rule.process.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("{}×{}，{refresh}", rule.width, rule.height)),
                        ),
                )
                .child(self.render_button(
                    ("rule-toggle", index),
                    state_label,
                    if rule.enabled { GRAY } else { GREEN },
                    cx,
                    move |this, cx| {
                        this.set_rule_enabled(index, !this.rules.rules[index].enabled);
                        cx.notify();
                    },
                ))
                .child(self.render_button(
                    ("rule-remove", index),
                    "删除",
                    RED,
                    cx,
                    move |this, cx| {
                        this.remove_rule(index);
                        cx.notify();
                    },
                ));
            section = section.child(row);
        }
        section = section.child(div().flex().gap_2().child(self.render_button(
            "rule-add",
            "添加规则",
            ACCENT,
            cx,
            |this, cx| {
                this.open_wizard();
                this.notice = None;
                cx.notify();
            },
        )));
        if let Some(wizard) = self.render_wizard(cx) {
            section = section.child(wizard);
        }
        section
    }
}

impl Render for ResMatchApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pause_label = if self.monitor.state() == State::Paused {
            "继续"
        } else {
            "暂停"
        };

        let mut logs = div()
            .id("logs")
            .flex()
            .flex_col()
            .gap_0p5()
            .p_3()
            .rounded_md()
            .bg(rgb(BG))
            .overflow_y_scroll()
            .max_h(px(180.0));
        if self.logs.is_empty() {
            logs = logs.child(div().text_xs().text_color(rgb(MUTED)).child("暂无日志"));
        }
        for line in &self.logs {
            logs = logs.child(div().text_xs().text_color(rgb(MUTED)).child(line.clone()));
        }

        let autostart_label = if self.rules.settings.autostart {
            "开机自动启动：已开启（点击关闭）"
        } else {
            "开机自动启动：已关闭（点击开启）"
        };

        let mut root = div()
            .id("root")
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .py_4()
            .px_4()
            .gap_3()
            .overflow_y_scroll();

        root = root
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().text_lg().child("ResMatch"))
                            .child(self.render_status_pill()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_button(
                                "toggle-pause",
                                pause_label,
                                ACCENT,
                                cx,
                                |this, cx| this.toggle_pause(cx),
                            ))
                            .child(self.render_button(
                                "restore",
                                "立即恢复",
                                ORANGE,
                                cx,
                                |this, cx| this.restore_and_pause(cx),
                            ))
                            .child(self.render_button(
                                "hide",
                                "隐藏到托盘",
                                GRAY,
                                cx,
                                |_this, cx| {
                                    crate::window_ctl::hide_window(cx);
                                },
                            )),
                    ),
            )
            .child(if let Some(notice) = &self.notice {
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(BORDER))
                    .text_sm()
                    .child(notice.clone())
                    .into_any_element()
            } else {
                div().into_any_element()
            });

        root = root
            .child(
                self.render_section("当前状态")
                    .child(self.render_info(
                        "桌面显示模式",
                        match &self.current_mode {
                            Ok(mode) => mode.to_string(),
                            Err(err) => format!("无法读取：{err}"),
                        },
                    ))
                    .child(self.render_info(
                        "命中的规则",
                        self.matched.clone().unwrap_or_else(|| "无".to_string()),
                    ))
                    .child(self.render_info(
                        "恢复状态",
                        if self.monitor.restore_owed() {
                            "桌面已切换，等待恢复"
                        } else {
                            "桌面未被改动"
                        },
                    )),
            )
            .child(self.render_rules(cx))
            .child(
                self.render_section("设置")
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("关闭窗口后程序继续在后台运行，通过托盘菜单退出。"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("全局热键 Ctrl+Alt+R：恢复分辨率并暂停。"),
                    )
                    .child(self.render_button(
                        "autostart",
                        autostart_label,
                        ACCENT,
                        cx,
                        |this, cx| {
                            this.set_autostart(!this.rules.settings.autostart);
                            cx.notify();
                        },
                    )),
            )
            .child(self.render_section("最近日志").child(logs));

        root
    }
}

/// 把显示模式列表整理为从高到低排列、不重复的分辨率列表。
fn unique_sizes(modes: &[DisplayMode]) -> Vec<(u32, u32)> {
    let mut sizes: Vec<(u32, u32)> = modes.iter().map(|mode| (mode.width, mode.height)).collect();
    sizes.sort_unstable_by_key(|&(width, height)| std::cmp::Reverse((width, height)));
    sizes.dedup();
    sizes
}

/// 把颜色略微调亮，用作按钮悬停时的颜色。
fn lighten(color: u32) -> u32 {
    let channel = |shift: u32| -> u32 {
        let value = (color >> shift) & 0xff;
        (value + 40).min(0xff)
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::{lighten, unique_sizes};
    use resmatch_core::display::DisplayMode;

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
    fn 调亮颜色时各通道不超过上限() {
        assert_eq!(lighten(0x000000), 0x282828);
        assert_eq!(lighten(0xffffff), 0xffffff);
    }
}
