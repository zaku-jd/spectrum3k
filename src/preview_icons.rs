use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::mem::size_of;
use std::path::Path;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::{
    ExtractIconExW, SHGSI_ICON, SHGSI_LARGEICON, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_FOLDER,
};
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON};
use windows::core::PCWSTR;

pub fn icons() -> Vec<String> {
    let root = std::env::var_os("WINDIR").map(std::path::PathBuf::from);
    unsafe {
        [
            root.as_ref()
                .and_then(|path| from_file(&path.join("explorer.exe")))
                .or_else(|| stock(SIID_FOLDER)),
            root.as_ref()
                .and_then(|path| from_file(&path.join("ImmersiveControlPanel/SystemSettings.exe"))),
            root.as_ref()
                .and_then(|path| from_file(&path.join("System32/notepad.exe"))),
        ]
        .into_iter()
        .flatten()
        .filter_map(|icon| {
            let png = icon_png(icon);
            let _ = DestroyIcon(icon);
            png
        })
        .collect()
    }
}

unsafe fn stock(id: windows::Win32::UI::Shell::SHSTOCKICONID) -> Option<HICON> {
    let mut info = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    SHGetStockIconInfo(id, SHGSI_ICON | SHGSI_LARGEICON, &mut info).ok()?;
    (!info.hIcon.is_invalid()).then_some(info.hIcon)
}

unsafe fn from_file(path: &Path) -> Option<HICON> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut icon = HICON::default();
    ExtractIconExW(PCWSTR(path.as_ptr()), 0, Some(&mut icon), None, 1);
    (!icon.is_invalid()).then_some(icon)
}

unsafe fn icon_png(icon: HICON) -> Option<String> {
    const SIZE: i32 = 32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        return None;
    }
    let mut bits = std::ptr::null_mut();
    let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(bitmap) => bitmap,
        Err(_) => {
            DeleteDC(dc);
            return None;
        }
    };
    let old = SelectObject(dc, bitmap);
    let rgba = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (SIZE * SIZE * 4) as usize);
    rgba.fill(0);
    let rendered = DrawIconEx(dc, 0, 0, icon, SIZE, SIZE, 0, HBRUSH::default(), DI_NORMAL).is_ok();
    GdiFlush();
    let alpha_present = rgba.chunks_exact(4).any(|pixel| pixel[3] != 0);
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        if !alpha_present {
            pixel[3] = if pixel[..3] == [0, 0, 0] { 0 } else { 255 };
        } else if pixel[3] > 0 && pixel[3] < 255 {
            let alpha = u16::from(pixel[3]);
            for value in &mut pixel[..3] {
                *value = (u16::from(*value) * 255 / alpha).min(255) as u8;
            }
        }
    }
    let mut encoded = Vec::new();
    let ok = rendered && {
        let mut encoder = png::Encoder::new(&mut encoded, SIZE as u32, SIZE as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(rgba))
            .is_ok()
    };
    SelectObject(dc, old);
    DeleteObject(bitmap);
    DeleteDC(dc);
    ok.then(|| format!("data:image/png;base64,{}", STANDARD.encode(encoded)))
}

pub fn user_image() -> Option<String> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("taskbar-preview.png");
    if std::fs::metadata(&path).ok()?.len() > 2 * 1024 * 1024 {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    Some(format!("data:image/png;base64,{}", STANDARD.encode(data)))
}
