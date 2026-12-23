//! 显示模式：读取当前显示模式、枚举可用模式、验证、切换与恢复。
//!
//! 对 Windows 系统接口的调用全部集中在本模块的 `platform` 子模块中。
//! 其他平台没有对应的实现，所有操作返回 [`DisplayError::UnsupportedPlatform`]，
//! 这样核心逻辑与状态机可以在 macOS 上编译和测试。

use std::fmt;

/// 判断实际刷新率与期望值是否匹配。
///
/// 允许 1 Hz 的误差，兼容系统把 60 Hz 报告为 59 Hz、把 144 Hz 报告为 143 Hz 的情况。
pub fn refresh_matches(actual: u32, wanted: u32) -> bool {
    actual.abs_diff(wanted) <= 1
}

/// 一个显示模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayMode {
    /// 宽度，单位为像素
    pub width: u32,
    /// 高度，单位为像素
    pub height: u32,
    /// 刷新率，单位为 Hz
    pub refresh: u32,
}

impl fmt::Display for DisplayMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}×{}@{}", self.width, self.height, self.refresh)
    }
}

/// 显示模式操作失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayError {
    /// 当前平台不支持切换显示模式
    UnsupportedPlatform,
    /// 无法取得主显示器
    NoPrimaryDisplay,
    /// 读取或枚举显示模式失败，内容为出错的系统接口名
    QueryFailed(&'static str),
    /// 目标显示模式在当前显示器上不可用
    ModeUnavailable(DisplayMode),
    /// 验证目标显示模式时系统接口返回失败，内容为返回值
    TestFailed(i32),
    /// 应用目标显示模式时系统接口返回失败，内容为返回值
    ApplyFailed(i32),
}

impl DisplayError {
    /// 说明系统接口的返回值含义。
    fn describe_code(code: i32) -> &'static str {
        match code {
            -2 => "显示模式不可用（DISP_CHANGE_BADMODE）",
            1 => "需要重启电脑才能生效（DISP_CHANGE_RESTART）",
            -1 => "系统未能完成切换（DISP_CHANGE_FAILED）",
            -4 => "传入的标志参数无效（DISP_CHANGE_BADFLAGS）",
            -5 => "传入的参数无效（DISP_CHANGE_BADPARAM）",
            _ => "系统接口返回了未识别的错误码",
        }
    }
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DisplayError::UnsupportedPlatform => write!(f, "当前平台不支持切换显示模式"),
            DisplayError::NoPrimaryDisplay => write!(f, "无法取得主显示器"),
            DisplayError::QueryFailed(api) => write!(f, "系统接口 {api} 读取显示模式失败"),
            DisplayError::ModeUnavailable(mode) => {
                write!(f, "显示器不支持显示模式 {mode}")
            }
            DisplayError::TestFailed(code) => {
                write!(
                    f,
                    "验证显示模式失败：{}（返回值 {code}）",
                    Self::describe_code(*code)
                )
            }
            DisplayError::ApplyFailed(code) => {
                write!(
                    f,
                    "应用显示模式失败：{}（返回值 {code}）",
                    Self::describe_code(*code)
                )
            }
        }
    }
}

impl std::error::Error for DisplayError {}

/// 一台显示器。第一版只操作主显示器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    /// 显示器设备名，例如 `\\.\DISPLAY1`
    device: String,
}

impl Display {
    /// 取得主显示器。
    pub fn primary() -> Result<Self, DisplayError> {
        platform::primary_device_name().map(|device| Display { device })
    }

    /// 按设备名打开一台显示器。设备名通常来自状态文件中的记录。
    pub fn by_device_name(device: &str) -> Self {
        Display {
            device: device.to_string(),
        }
    }

    /// 显示器设备名。
    pub fn device_name(&self) -> &str {
        &self.device
    }

    /// 读取当前的显示模式。
    pub fn current_mode(&self) -> Result<DisplayMode, DisplayError> {
        platform::current_mode(&self.device)
    }

    /// 读取系统持久化的桌面显示模式（注册表中记录的桌面默认模式）。
    ///
    /// 切换与恢复时会通过 `CDS_UPDATEREGISTRY` 让该值与当前模式保持一致，
    /// 避免独占全屏程序失去焦点时把桌面恢复成旧分辨率。
    pub fn persistent_mode(&self) -> Result<DisplayMode, DisplayError> {
        platform::persistent_mode(&self.device)
    }

    /// 在显示器支持的显示模式中查找与目标匹配的一项。
    ///
    /// 刷新率优先取完全相等的模式，其次取相差 1 Hz 以内的模式；
    /// 没有匹配时返回 [`DisplayError::ModeUnavailable`]。
    pub fn find_mode(
        &self,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> Result<DisplayMode, DisplayError> {
        platform::find_mode(&self.device, width, height, refresh)
    }

    /// 把显示器切换到指定的显示模式。
    ///
    /// 先验证目标模式是否可用，再应用；应用时同步写入注册表，使系统持久桌面模式
    /// 与当前模式一致，从而避免独占全屏程序切换时把桌面恢复成旧分辨率。
    /// 恢复桌面时同样通过本函数写回原模式。返回值是切换后实际生效的显示模式。
    pub fn apply(&self, mode: &DisplayMode) -> Result<DisplayMode, DisplayError> {
        platform::apply(&self.device, mode)
    }

    /// 列出显示器支持的全部显示模式，去重后按刷新率、宽度、高度从高到低排列。
    pub fn available_modes(&self) -> Result<Vec<DisplayMode>, DisplayError> {
        platform::available_modes(&self.device)
    }
}

#[cfg(not(windows))]
mod platform {
    /// 非 Windows 平台没有实现，所有操作统一返回不支持。
    use super::{DisplayError, DisplayMode};

    fn unsupported<T>() -> Result<T, DisplayError> {
        Err(DisplayError::UnsupportedPlatform)
    }

    pub fn primary_device_name() -> Result<String, DisplayError> {
        unsupported()
    }

    pub fn current_mode(_device: &str) -> Result<DisplayMode, DisplayError> {
        unsupported()
    }

    pub fn persistent_mode(_device: &str) -> Result<DisplayMode, DisplayError> {
        unsupported()
    }

    pub fn available_modes(_device: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        unsupported()
    }

    pub fn find_mode(
        _device: &str,
        _width: u32,
        _height: u32,
        _refresh: u32,
    ) -> Result<DisplayMode, DisplayError> {
        unsupported()
    }

    pub fn apply(_device: &str, _mode: &DisplayMode) -> Result<DisplayMode, DisplayError> {
        unsupported()
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW,
        DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
        ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, ENUM_REGISTRY_SETTINGS,
        EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW,
        MonitorFromPoint,
    };
    use windows::core::PCWSTR;

    use super::{DisplayError, DisplayMode, refresh_matches};

    /// 把设备名转换为以 0 结尾的 UTF-16 编码，供系统接口使用。
    fn wide_device(device: &str) -> Vec<u16> {
        device.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 读取以 0 结尾的 UTF-16 数组中的字符串。
    fn utf16_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// 把系统接口返回的显示模式转换为 [`DisplayMode`]。
    fn to_display_mode(mode: &DEVMODEW) -> DisplayMode {
        DisplayMode {
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            refresh: mode.dmDisplayFrequency,
        }
    }

    /// 构造只包含宽度、高度与刷新率三项的显示模式参数。
    fn to_devmode(mode: &DisplayMode) -> DEVMODEW {
        let mut devmode = DEVMODEW::default();
        devmode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        devmode.dmPelsWidth = mode.width;
        devmode.dmPelsHeight = mode.height;
        devmode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
        // 刷新率为 0 或 1 表示系统没有提供有效数值，此时不指定刷新率，由系统自行选择
        if mode.refresh > 1 {
            devmode.dmDisplayFrequency = mode.refresh;
            devmode.dmFields |= DM_DISPLAYFREQUENCY;
        }
        devmode
    }

    /// 读取当前的显示模式。
    fn query_current(device: PCWSTR) -> Result<DEVMODEW, DisplayError> {
        let mut mode = DEVMODEW::default();
        mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        // SAFETY: device 指向有效的以 0 结尾的字符串，mode 已按接口要求填入 dmSize。
        if !unsafe { EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool() {
            return Err(DisplayError::QueryFailed("EnumDisplaySettingsW"));
        }
        Ok(mode)
    }

    /// 枚举显示器支持的全部显示模式。
    fn enumerate(device: PCWSTR) -> Result<Vec<DEVMODEW>, DisplayError> {
        let mut modes = Vec::new();
        for index in 0u32.. {
            let mut mode = DEVMODEW::default();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            // SAFETY: device 指向有效的以 0 结尾的字符串，mode 已按接口要求填入 dmSize。
            // 索引超出范围时接口返回失败，枚举到此结束。
            if !unsafe {
                EnumDisplaySettingsW(device, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode)
            }
            .as_bool()
            {
                break;
            }
            modes.push(mode);
        }
        if modes.is_empty() {
            return Err(DisplayError::QueryFailed("EnumDisplaySettingsW"));
        }
        Ok(modes)
    }

    /// 在枚举结果中选出与目标匹配的显示模式。
    fn pick_mode(modes: &[DEVMODEW], width: u32, height: u32, refresh: u32) -> Option<DisplayMode> {
        let mut candidates: Vec<&DEVMODEW> = modes
            .iter()
            .filter(|mode| mode.dmPelsWidth == width && mode.dmPelsHeight == height)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        if refresh > 1 {
            return candidates
                .iter()
                .find(|mode| mode.dmDisplayFrequency == refresh)
                .or_else(|| {
                    candidates
                        .iter()
                        .find(|mode| refresh_matches(mode.dmDisplayFrequency, refresh))
                })
                .map(|mode| to_display_mode(mode));
        }
        // 没有指定刷新率时取最高的一项
        candidates.sort_by_key(|mode| std::cmp::Reverse(mode.dmDisplayFrequency));
        Some(to_display_mode(candidates[0]))
    }

    /// 调用系统接口切换显示模式，返回接口的返回值。
    fn change(device: PCWSTR, devmode: &DEVMODEW, flags: CDS_TYPE) -> i32 {
        // SAFETY: device 指向有效的以 0 结尾的字符串，devmode 指向按接口要求填写的结构。
        unsafe { ChangeDisplaySettingsExW(device, Some(devmode), None, flags, None) }.0
    }

    pub fn primary_device_name() -> Result<String, DisplayError> {
        // SAFETY: 参数均为有效值；找不到显示器时接口返回空句柄。
        let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        if monitor.0.is_null() {
            return Err(DisplayError::NoPrimaryDisplay);
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: monitor 是接口返回的有效句柄；info 已按接口要求填入 cbSize，
        // 以 MONITORINFO 大小的指针传入，接口按 cbSize 写入包括设备名在内的完整结构。
        let ok = unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut _) };
        if !ok.as_bool() {
            return Err(DisplayError::NoPrimaryDisplay);
        }
        let device = utf16_to_string(&info.szDevice);
        if device.is_empty() {
            return Err(DisplayError::NoPrimaryDisplay);
        }
        Ok(device)
    }

    pub fn current_mode(device: &str) -> Result<DisplayMode, DisplayError> {
        let wide = wide_device(device);
        let mode = query_current(PCWSTR(wide.as_ptr()))?;
        Ok(to_display_mode(&mode))
    }

    pub fn persistent_mode(device: &str) -> Result<DisplayMode, DisplayError> {
        let wide = wide_device(device);
        let mut mode = DEVMODEW::default();
        mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        // SAFETY: device 指向有效的以 0 结尾的字符串，mode 已按接口要求填入 dmSize。
        if !unsafe {
            EnumDisplaySettingsW(PCWSTR(wide.as_ptr()), ENUM_REGISTRY_SETTINGS, &mut mode)
        }
        .as_bool()
        {
            return Err(DisplayError::QueryFailed("EnumDisplaySettingsW"));
        }
        Ok(to_display_mode(&mode))
    }

    pub fn find_mode(
        device: &str,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> Result<DisplayMode, DisplayError> {
        let wide = wide_device(device);
        let modes = enumerate(PCWSTR(wide.as_ptr()))?;
        pick_mode(&modes, width, height, refresh).ok_or(DisplayError::ModeUnavailable(
            DisplayMode {
                width,
                height,
                refresh,
            },
        ))
    }

    pub fn apply(device: &str, mode: &DisplayMode) -> Result<DisplayMode, DisplayError> {
        let wide = wide_device(device);
        let device = PCWSTR(wide.as_ptr());
        let target = to_devmode(mode);

        // 先验证目标模式是否可用
        let code = change(device, &target, CDS_TEST);
        if code != DISP_CHANGE_SUCCESSFUL.0 {
            return Err(DisplayError::TestFailed(code));
        }
        // 使用 CDS_UPDATEREGISTRY 同步写入注册表，使系统持久桌面模式始终与当前一致：
        // 独占全屏程序（如 CS2）Alt+Tab 最小化时系统恢复的是持久桌面模式，
        // 若注册表仍是旧分辨率，桌面会先被切回旧值再被校正。
        let code = change(device, &target, CDS_UPDATEREGISTRY);
        if code != DISP_CHANGE_SUCCESSFUL.0 {
            return Err(DisplayError::ApplyFailed(code));
        }
        // 切换已经生效。此时即使读取失败，也按目标模式上报，不能把一次成功的切换当作失败处理
        Ok(query_current(device)
            .map(|mode| to_display_mode(&mode))
            .unwrap_or(*mode))
    }

    pub fn available_modes(device: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        let wide = wide_device(device);
        let modes = enumerate(PCWSTR(wide.as_ptr()))?;
        let mut result: Vec<DisplayMode> = modes.iter().map(to_display_mode).collect();
        // 枚举结果中包含颜色深度等参数不同的重复项，这里只保留显示模式层面的唯一值
        result.sort_unstable_by_key(|mode| {
            std::cmp::Reverse((mode.refresh, mode.width, mode.height))
        });
        result.dedup();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{Display, DisplayError, DisplayMode, refresh_matches};

    #[test]
    fn 刷新率允许一赫兹的误差() {
        assert!(refresh_matches(60, 60));
        assert!(refresh_matches(59, 60));
        assert!(refresh_matches(61, 60));
        assert!(!refresh_matches(120, 60));
    }

    #[test]
    fn 显示模式的文案格式() {
        let mode = DisplayMode {
            width: 2560,
            height: 1440,
            refresh: 144,
        };
        assert_eq!(mode.to_string(), "2560×1440@144");
    }

    #[test]
    fn 按设备名打开的显示器保留设备名() {
        let display = Display::by_device_name(r"\\.\DISPLAY1");
        assert_eq!(display.device_name(), r"\\.\DISPLAY1");
    }

    #[cfg(not(windows))]
    #[test]
    fn 非_windows_平台上的操作均返回不支持() {
        assert_eq!(
            Display::primary().unwrap_err(),
            DisplayError::UnsupportedPlatform
        );
        let display = Display::by_device_name(r"\\.\DISPLAY1");
        assert_eq!(
            display.current_mode().unwrap_err(),
            DisplayError::UnsupportedPlatform
        );
        assert_eq!(
            display.find_mode(1920, 1200, 144).unwrap_err(),
            DisplayError::UnsupportedPlatform
        );
        assert_eq!(
            display
                .apply(&DisplayMode {
                    width: 1920,
                    height: 1200,
                    refresh: 144
                })
                .unwrap_err(),
            DisplayError::UnsupportedPlatform
        );
    }

    #[test]
    fn 错误文案包含失败原因() {
        let err = DisplayError::ModeUnavailable(DisplayMode {
            width: 1920,
            height: 1200,
            refresh: 144,
        });
        assert_eq!(err.to_string(), "显示器不支持显示模式 1920×1200@144");

        let err = DisplayError::ApplyFailed(-2);
        assert!(err.to_string().contains("DISP_CHANGE_BADMODE"));
    }
}
