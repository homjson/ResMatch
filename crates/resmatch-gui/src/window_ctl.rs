//! 主窗口的隐藏与显示。
//!
//! 关闭主窗口时程序不退出，只是把窗口隐藏到后台；通过托盘菜单或左键单击托盘图标可以重新显示。

use gpui::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// 隐藏主窗口。窗口保持存在，只是不显示。
pub fn hide_window(cx: &mut App) {
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, cx| hide_one(window, cx));
    }
}

/// 隐藏指定的窗口。
pub fn hide_one(window: &mut Window, cx: &mut App) {
    #[cfg(windows)]
    let _ = cx;
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::ShowWindow;
        if let Some(hwnd) = raw_hwnd(window) {
            // SAFETY: hwnd 是窗口自身的有效句柄；ShowWindow 可以从窗口所在线程调用。
            unsafe {
                let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
        }
    }
    #[cfg(not(windows))]
    cx.hide();
}

/// 显示并激活主窗口。
pub fn show_window(cx: &mut App) {
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, cx| {
            #[cfg(windows)]
            let _ = cx;
            #[cfg(windows)]
            {
                use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow};
                if let Some(hwnd) = raw_hwnd(window) {
                    // SAFETY: hwnd 是窗口自身的有效句柄。
                    unsafe {
                        let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOW);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
            }
            #[cfg(not(windows))]
            {
                cx.activate(true);
                window.activate_window();
            }
        });
    }
    #[cfg(windows)]
    {
        cx.activate(true);
    }
    #[cfg(not(windows))]
    let _ = cx;
}

/// 取得窗口在 Windows 下的句柄。
#[cfg(windows)]
fn raw_hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    match HasWindowHandle::window_handle(window) {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(handle) => Some(windows::Win32::Foundation::HWND(
                handle.hwnd.get() as *mut core::ffi::c_void,
            )),
            _ => None,
        },
        Err(_) => None,
    }
}
