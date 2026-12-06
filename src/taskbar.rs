use std::mem::size_of;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Main Explorer taskbar bounds in physical screen coordinates.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Taskbar {
    hwnd: HWND,
    pub rect: RECT,
}

impl Taskbar {
    pub fn hwnd(self) -> HWND {
        self.hwnd
    }

    pub fn locate() -> Option<Self> {
        unsafe {
            let hwnd = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
            if !IsWindowVisible(hwnd).as_bool() {
                return None;
            }

            let mut window = RECT::default();
            GetWindowRect(hwnd, &mut window).ok()?;
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return None;
            }
            let rect = intersection(window, info.rcMonitor)?;
            // A mostly off-screen taskbar is collapsed or in its auto-hide animation.
            if rect.bottom - rect.top <= (window.bottom - window.top) / 2
                || foreground_is_fullscreen(hwnd, info.rcMonitor)
            {
                return None;
            }
            Some(Self { hwnd, rect })
        }
    }
}

pub fn use_physical_coordinates() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

unsafe fn foreground_is_fullscreen(taskbar: HWND, monitor: RECT) -> bool {
    let hwnd = GetForegroundWindow();
    if hwnd.is_invalid() || hwnd == taskbar || hwnd == GetShellWindow() {
        return false;
    }
    // A captioned maximized window may fill an auto-hide monitor's work area.
    let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
    if IsZoomed(hwnd).as_bool() && style.contains(WS_CAPTION) {
        return false;
    }

    let mut bounds = RECT::default();
    let visible_bounds = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut bounds as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    );
    if visible_bounds.is_err() && GetWindowRect(hwnd, &mut bounds).is_err() {
        return false;
    }
    bounds.left <= monitor.left
        && bounds.top <= monitor.top
        && bounds.right >= monitor.right
        && bounds.bottom >= monitor.bottom
}

fn intersection(a: RECT, b: RECT) -> Option<RECT> {
    let rect = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}
