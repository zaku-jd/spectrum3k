use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*};
use windows::core::*;

/// Tray icon manager.
pub struct TrayIcon {
    hwnd: HWND,
    icon_uid: u32,
    variant: TrayIconVariant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TrayIconVariant {
    resource_id: u16,
    dpi: u32,
}

impl TrayIconVariant {
    fn for_taskbar(owner: HWND) -> Self {
        unsafe {
            let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or(owner);
            let mut light = 0u32;
            let mut bytes = size_of::<u32>() as u32;
            let color_mode = RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("SystemUsesLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut bytes),
            );
            Self {
                resource_id: if color_mode == ERROR_SUCCESS && light != 0 {
                    2
                } else {
                    1
                },
                dpi: GetDpiForWindow(taskbar).max(96),
            }
        }
    }

    unsafe fn load(self) -> Result<HICON> {
        let module = GetModuleHandleW(None)?;
        let icon = LoadImageW(
            HINSTANCE(module.0),
            PCWSTR(self.resource_id as usize as *const u16),
            IMAGE_ICON,
            GetSystemMetricsForDpi(SM_CXSMICON, self.dpi),
            GetSystemMetricsForDpi(SM_CYSMICON, self.dpi),
            IMAGE_FLAGS(0),
        )?;
        Ok(HICON(icon.0))
    }
}

pub const TRAY_MSG: u32 = WM_APP;
pub const CMD_SHOW_CONFIG: u32 = WM_APP + 1;
pub const CMD_START: u32 = WM_APP + 3;
pub const CMD_STOP: u32 = WM_APP + 4;
pub const CMD_EXIT: u32 = WM_APP + 5;

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let variant = TrayIconVariant::for_taskbar(hwnd);
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 459,
                uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
                uCallbackMessage: TRAY_MSG,
                hIcon: variant.load()?,
                ..std::mem::zeroed()
            };

            let tip_bytes = b"Spectrum3K\0";
            for (i, &b) in tip_bytes.iter().enumerate() {
                if i < nid.szTip.len() {
                    nid.szTip[i] = b as u16;
                }
            }

            let added = Shell_NotifyIconW(NIM_ADD, &nid);
            let _ = DestroyIcon(nid.hIcon);
            added.ok()?;

            Ok(Self {
                hwnd,
                icon_uid: 459,
                variant,
            })
        }
    }

    pub fn refresh_appearance(&mut self) -> Result<()> {
        let variant = TrayIconVariant::for_taskbar(self.hwnd);
        if self.variant == variant {
            return Ok(());
        }
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: self.icon_uid,
                uFlags: NIF_ICON,
                hIcon: variant.load()?,
                ..Default::default()
            };
            let modified = Shell_NotifyIconW(NIM_MODIFY, &nid);
            let _ = DestroyIcon(nid.hIcon);
            modified.ok()?;
        }
        self.variant = variant;
        Ok(())
    }

    pub fn remove(&self) {
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: self.icon_uid,
                ..std::mem::zeroed()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    pub fn show_context_menu(&self, is_running: bool) {
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);

            let hmenu = CreatePopupMenu().unwrap();
            let _ = AppendMenuW(
                hmenu,
                MENU_ITEM_FLAGS(0),
                CMD_SHOW_CONFIG as usize,
                w!("&Settings"),
            );
            if is_running {
                let _ = AppendMenuW(hmenu, MENU_ITEM_FLAGS(0), CMD_STOP as usize, w!("S&top"));
            } else {
                let _ = AppendMenuW(hmenu, MENU_ITEM_FLAGS(0), CMD_START as usize, w!("S&tart"));
            }
            let _ = AppendMenuW(hmenu, MENU_ITEM_FLAGS(0), CMD_EXIT as usize, w!("&Exit"));

            let _ = SetForegroundWindow(self.hwnd);
            TrackPopupMenu(hmenu, TPM_BOTTOMALIGN, pt.x, pt.y, 0, self.hwnd, None);
            let _ = DestroyMenu(hmenu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW};

    #[test]
    fn both_tray_themes_load_a_native_16_pixel_icon() -> Result<()> {
        unsafe {
            for resource_id in [1, 2] {
                let icon = TrayIconVariant {
                    resource_id,
                    dpi: 96,
                }
                .load()?;
                let mut info = ICONINFO::default();
                let inspected = GetIconInfo(icon, &mut info);
                let _ = DestroyIcon(icon);
                inspected?;
                let mut bitmap = BITMAP::default();
                let written = GetObjectW(
                    info.hbmColor,
                    size_of::<BITMAP>() as i32,
                    Some((&raw mut bitmap).cast()),
                );
                let _ = DeleteObject(info.hbmColor);
                let _ = DeleteObject(info.hbmMask);
                assert_eq!(written, size_of::<BITMAP>() as i32);
                assert_eq!((bitmap.bmWidth, bitmap.bmHeight), (16, 16));
            }
        }
        Ok(())
    }
}
