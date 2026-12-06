use crate::{
    config::{MeterTone, Settings},
    preview_icons,
    renderer::SharedFalloff,
    tray,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use std::cell::Cell;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::{Dwm::*, Gdi::*};
use windows::Win32::System::{
    Com::*, LibraryLoader::GetModuleHandleW, WinRT::EventRegistrationToken,
};
use windows::Win32::UI::{HiDpi::*, Shell::ShellExecuteW, WindowsAndMessaging::*};
use windows::core::{Error, Interface, PCWSTR, PWSTR, w};

const CLASS: PCWSTR = w!("SPECTRUM3K_SETTINGS");
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE((WS_OVERLAPPEDWINDOW.0 & !WS_MAXIMIZEBOX.0) | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WS_EX_DLGMODALFRAME;
const OPEN_SETTINGS: u32 = WM_APP + 20;
const PREVIEW_READY: u32 = WM_APP + 21;
const SETTINGS_DIRTY: u32 = WM_APP + 22;
const SAVE_SETTINGS: u32 = WM_APP + 23;
const RESTART_CAPTURE: u32 = WM_APP + 24;
const PREVIEW_TIMER: usize = 1;
const SAVE_TIMER: usize = 2;
const BACKGROUND: COLORREF = COLORREF(0x171717);
const REPO_URL: &str = "https://github.com/zaku-jd/spectrum3k";

struct Ui {
    settings: Arc<Mutex<Settings>>,
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedFalloff>>,
    start: Box<dyn Fn()>,
    stop: Box<dyn Fn()>,
    tray: Option<tray::TrayIcon>,
    taskbar_created: u32,
    view: Option<View>,
    initializing: bool,
    pending_save: bool,
    last_frame: Option<(Vec<i16>, Vec<i16>)>,
    last_taskbar_size: Option<(i32, i32)>,
    brush: HBRUSH,
}

struct View {
    controller: ICoreWebView2Controller,
    web: ICoreWebView2,
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.Close();
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    Ready,
    Update { settings: Settings },
    Flush,
    Restart,
    OpenRepo,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

unsafe fn send_json(web: &ICoreWebView2, message: serde_json::Value) {
    let text = wide(&message.to_string());
    if let Err(error) = unsafe { web.PostWebMessageAsJson(PCWSTR(text.as_ptr())) } {
        log::debug!("Settings message could not be sent: {error}");
    }
}

fn document() -> String {
    let css = include_str!("settings.css").replace(
        "FONT_DATA",
        &STANDARD.encode(include_bytes!("../assets/GoogleSans.woff2")),
    );
    include_str!("settings.html")
        .replace("/*APP_STYLE*/", &css)
        .replace(
            "/*APP_DEFAULTS*/",
            &serde_json::to_string(&Settings::default()).unwrap(),
        )
        .replace(
            "/*METER_PALETTES*/",
            &json!(MeterTone::ALL.map(|tone| (tone, tone.stops()))).to_string(),
        )
        .replace("APP_REPO_URL", REPO_URL)
        .replace("/*APP_SCRIPT*/", include_str!("settings.js"))
}

unsafe fn create_view(
    hwnd: HWND,
    settings: Arc<Mutex<Settings>>,
) -> std::result::Result<View, Box<dyn std::error::Error>> {
    let directory = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Spectrum3K")
        .join("WebView");
    let folder: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
    let (environment_tx, environment_rx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(folder.as_ptr()),
                None,
                &handler,
            )
            .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |status, environment| {
            status?;
            let _ = environment_tx.send(environment);
            Ok(())
        }),
    )
    .map_err(|error| format!("Failed to initialize WebView2: {error:?}"))?;
    let environment = environment_rx
        .recv()?
        .ok_or_else(|| Error::from(E_POINTER))?;
    let (controller_tx, controller_rx) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            environment
                .CreateCoreWebView2Controller(hwnd, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |status, controller| {
            status?;
            let _ = controller_tx.send(controller);
            Ok(())
        }),
    )
    .map_err(|error| format!("Failed to create a WebView2 controller: {error:?}"))?;
    let controller = controller_rx
        .recv()?
        .ok_or_else(|| Error::from(E_POINTER))?;
    let web = controller.CoreWebView2()?;
    let view = View { controller, web };
    if let Ok(controller2) = view.controller.cast::<ICoreWebView2Controller2>() {
        controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
            A: 255,
            R: 23,
            G: 23,
            B: 23,
        })?;
    }
    let options = view.web.Settings()?;
    options.SetAreDevToolsEnabled(false)?;
    options.SetAreDefaultContextMenusEnabled(false)?;
    options.SetIsZoomControlEnabled(false)?;
    if let Ok(options3) = options.cast::<ICoreWebView2Settings3>() {
        options3.SetAreBrowserAcceleratorKeysEnabled(false)?;
    }
    let mut token = EventRegistrationToken::default();
    let loading_document = Cell::new(true);
    view.web.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let uri = CoTaskMemPWSTR::from(uri).to_string();
                let allowed = loading_document.replace(false)
                    && (uri == "about:blank" || uri.starts_with("data:text/html"));
                log::debug!(
                    "Settings navigation scheme {} (allowed: {allowed})",
                    uri.split(':').next().unwrap_or("")
                );
                args.SetCancel(!allowed)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    view.web.add_NavigationCompleted(
        &NavigationCompletedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut success = BOOL::default();
                args.IsSuccess(&mut success)?;
                if !success.as_bool() {
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    args.WebErrorStatus(&mut status)?;
                    log::debug!(
                        "Settings navigation failed with WebView2 status {}",
                        status.0
                    );
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    view.web.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetHandled(true)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    view.web.add_WebMessageReceived(&WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
        let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
        let mut source = PWSTR::null();
        args.Source(&mut source)?;
        if CoTaskMemPWSTR::from(source).to_string() != "about:blank" { return Ok(()) }
        let mut text = PWSTR::null();
        args.WebMessageAsJson(&mut text)?;
        let raw = CoTaskMemPWSTR::from(text).to_string();
        if raw.len() > 4096 { return Ok(()) }
        match serde_json::from_str::<Message>(&raw) {
            Ok(Message::Ready) => {
                let config = settings.lock().unwrap().clone();
                send_json(&sender, json!({
                    "type": "init", "settings": config,
                    "icons": preview_icons::icons(), "taskbar_image": preview_icons::user_image(),
                }));
                let _ = PostMessageW(hwnd, PREVIEW_READY, WPARAM(0), LPARAM(0));
            }
            Ok(Message::Update { settings: mut updated }) => {
                updated.normalize();
                let mut current = settings.lock().unwrap();
                if *current != updated {
                    *current = updated;
                    let _ = PostMessageW(hwnd, SETTINGS_DIRTY, WPARAM(0), LPARAM(0));
                }
            }
            Ok(Message::Flush) => { let _ = PostMessageW(hwnd, SAVE_SETTINGS, WPARAM(0), LPARAM(0)); }
            Ok(Message::Restart) => { let _ = PostMessageW(hwnd, RESTART_CAPTURE, WPARAM(0), LPARAM(0)); }
            Ok(Message::OpenRepo) => {
                let url = wide(REPO_URL);
                let result = ShellExecuteW(hwnd, w!("open"), PCWSTR(url.as_ptr()), None, None, SW_SHOWNORMAL);
                if result.0 as isize <= 32 {
                    send_json(&sender, json!({ "type": "error", "message": "Couldn't open GitHub in the default browser." }));
                }
            }
            Err(error) => log::debug!("Unknown settings message: {error}"),
        }
        Ok(())
    })), &mut token)?;
    resize_view(hwnd, &view);
    view.controller.SetIsVisible(IsWindowVisible(hwnd))?;
    view.web
        .NavigateToString(PCWSTR(wide(&document()).as_ptr()))?;
    Ok(view)
}

unsafe fn resize_view(hwnd: HWND, view: &View) {
    let mut rect = RECT::default();
    if GetClientRect(hwnd, &mut rect).is_ok() {
        let _ = view.controller.SetBounds(rect);
    }
}

impl Ui {
    unsafe fn preview(&mut self) {
        let Some(view) = &self.view else { return };
        let shared = self.shared.lock().unwrap();
        let live = shared.peaks.iter().chain(&shared.falloff).any(|&v| v != 0);
        let same = match (&self.last_frame, live) {
            (Some((values, peaks)), true) => *values == shared.falloff && *peaks == shared.peaks,
            (None, false) => true,
            _ => false,
        };
        let taskbar_size = shared.taskbar_size;
        if same && self.last_taskbar_size == taskbar_size {
            return;
        }
        self.last_taskbar_size = taskbar_size;
        if live {
            let (values, peaks) = self
                .last_frame
                .get_or_insert_with(|| (Vec::new(), Vec::new()));
            values.clone_from(&shared.falloff);
            peaks.clone_from(&shared.peaks);
        } else {
            self.last_frame = None;
        }
        drop(shared);
        match &self.last_frame {
            Some((values, peaks)) => send_json(
                &view.web,
                json!({
                    "type": "spectrum", "values": values, "peaks": peaks, "taskbar_size": taskbar_size,
                }),
            ),
            None => send_json(
                &view.web,
                json!({ "type": "spectrum", "taskbar_size": taskbar_size }),
            ),
        }
    }

    fn save(&mut self) {
        if !self.pending_save {
            return;
        }
        let settings = self.settings.lock().unwrap().clone();
        match settings.save() {
            Ok(()) => self.pending_save = false,
            Err(error) => {
                log::warn!("Failed to save settings: {error}");
                if let Some(view) = &self.view {
                    unsafe {
                        send_json(
                            &view.web,
                            json!({ "type": "error", "message": format!("Couldn't save settings: {error}") }),
                        )
                    }
                }
            }
        }
    }
}

pub fn run_ui(
    settings: Arc<Mutex<Settings>>,
    running: Arc<AtomicBool>,
    start: Box<dyn Fn()>,
    stop: Box<dyn Fn()>,
    shared: Arc<Mutex<SharedFalloff>>,
) {
    crate::taskbar::use_physical_coordinates();
    unsafe {
        if let Err(error) = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() {
            log::error!("Settings COM initialization failed: {error}");
            return;
        }
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
        let icon = LoadIconW(instance, PCWSTR(1 as *const u16)).unwrap_or_default();
        let brush = CreateSolidBrush(BACKGROUND);
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let dpi = GetDpiForSystem().max(96);
        let mut bounds = RECT {
            right: 480 * dpi as i32 / 96,
            bottom: 660 * dpi as i32 / 96,
            ..Default::default()
        };
        let _ = AdjustWindowRectExForDpi(&mut bounds, STYLE, false, EX_STYLE, dpi);
        let (mut width, mut height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut monitor_info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (left, top) = if GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            let work = monitor_info.rcWork;
            let (work_width, work_height) = (work.right - work.left, work.bottom - work.top);
            width = width.min(work_width);
            height = height.min(work_height);
            (
                work.left + (work_width - width) / 2,
                work.top + (work_height - height) / 2,
            )
        } else {
            (CW_USEDEFAULT, CW_USEDEFAULT)
        };
        let hwnd = CreateWindowExW(
            EX_STYLE,
            CLASS,
            w!("Spectrum3K"),
            STYLE,
            left,
            top,
            width,
            height,
            None,
            None,
            instance,
            None,
        )
        .expect("Failed to create settings window");
        let dark = TRUE;
        let caption = BACKGROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<BOOL>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const caption).cast(),
            size_of::<COLORREF>() as u32,
        );
        let mut state = Box::new(Ui {
            settings,
            running,
            shared,
            start,
            stop,
            tray: tray::TrayIcon::new(hwnd).ok(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            view: None,
            initializing: false,
            pending_save: false,
            last_frame: None,
            last_taskbar_size: None,
            brush,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut Ui) as isize);
        if std::env::args_os().any(|arg| arg == "--settings") {
            let _ = PostMessageW(hwnd, OPEN_SETTINGS, WPARAM(0), LPARAM(0));
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.hwnd == hwnd && message.message == OPEN_SETTINGS {
                show_window(hwnd);
                if state.view.is_none() && !state.initializing {
                    state.initializing = true;
                    match create_view(hwnd, state.settings.clone()) {
                        Ok(view) => state.view = Some(view),
                        Err(error) => {
                            log::error!("Failed to open settings: {error}");
                            let text = wide(&format!(
                                "Spectrum3K couldn't open its settings. Check that the Microsoft Edge WebView2 Runtime is installed.\n\n{error}"
                            ));
                            MessageBoxW(
                                hwnd,
                                PCWSTR(text.as_ptr()),
                                w!("Spectrum3K"),
                                MB_OK | MB_ICONERROR,
                            );
                            ShowWindow(hwnd, SW_HIDE);
                        }
                    }
                    state.initializing = false;
                }
                continue;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        state.save();
        state.view = None;
        state.tray = None;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        DeleteObject(brush);
        drop(state);
        CoUninitialize();
    }
}

unsafe fn show_window(hwnd: HWND) {
    ShowWindow(
        hwnd,
        if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    SetForegroundWindow(hwnd);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ui;
    let Some(state) = state.as_mut() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_ERASEBKGND if state.view.is_some() => LRESULT(1),
        WM_PAINT if state.view.is_none() => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            FillRect(dc, &paint.rcPaint, state.brush);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0xd0d0d0));
            let mut text = wide("Opening Spectrum3K settings…");
            let length = text.len() - 1;
            DrawTextW(
                dc,
                &mut text[..length],
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_SIZE => {
            if let Some(view) = &state.view {
                resize_view(hwnd, view);
                let _ = view.controller.SetIsVisible(
                    wparam.0 as u32 != SIZE_MINIMIZED && IsWindowVisible(hwnd).as_bool(),
                );
            }
            LRESULT(0)
        }
        WM_SHOWWINDOW => {
            if let Some(view) = &state.view {
                let _ = view.controller.SetIsVisible(wparam.0 != 0);
            }
            if wparam.0 != 0 {
                SetTimer(hwnd, PREVIEW_TIMER, 33, None);
            } else {
                let _ = KillTimer(hwnd, PREVIEW_TIMER);
                state.save();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            if let Some(tray) = &mut state.tray {
                let _ = tray.refresh_appearance();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            if let Some(tray) = &mut state.tray {
                let _ = tray.refresh_appearance();
            }
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            info.ptMinTrackSize = POINT {
                x: 340 * dpi / 96,
                y: 460 * dpi / 96,
            };
            LRESULT(0)
        }
        PREVIEW_READY => {
            state.last_frame = None;
            state.last_taskbar_size = None;
            state.preview();
            LRESULT(0)
        }
        SETTINGS_DIRTY => {
            state.pending_save = true;
            SetTimer(hwnd, SAVE_TIMER, 200, None);
            LRESULT(0)
        }
        SAVE_SETTINGS => {
            let _ = KillTimer(hwnd, SAVE_TIMER);
            state.save();
            LRESULT(0)
        }
        RESTART_CAPTURE => {
            (state.stop)();
            (state.start)();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == PREVIEW_TIMER => {
            if !IsIconic(hwnd).as_bool() {
                state.preview();
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == SAVE_TIMER => {
            let _ = KillTimer(hwnd, SAVE_TIMER);
            state.save();
            LRESULT(0)
        }
        WM_COMMAND => {
            match (wparam.0 & 0xFFFF) as u32 {
                tray::CMD_SHOW_CONFIG => {
                    let _ = PostMessageW(hwnd, OPEN_SETTINGS, WPARAM(0), LPARAM(0));
                }
                tray::CMD_START => (state.start)(),
                tray::CMD_STOP => (state.stop)(),
                tray::CMD_EXIT => PostQuitMessage(0),
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            }
            LRESULT(0)
        }
        tray::TRAY_MSG => {
            match (lparam.0 & 0xFFFF) as u32 {
                WM_LBUTTONDBLCLK => {
                    let _ = PostMessageW(hwnd, OPEN_SETTINGS, WPARAM(0), LPARAM(0));
                }
                WM_RBUTTONDOWN | WM_CONTEXTMENU => {
                    if let Some(tray) = &state.tray {
                        tray.show_context_menu(state.running.load(Ordering::Relaxed));
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION if wparam.0 != 0 => {
            state.save();
            PostQuitMessage(0);
            LRESULT(0)
        }
        msg if msg == state.taskbar_created && msg != 0 => {
            drop(state.tray.take());
            state.tray = tray::TrayIcon::new(hwnd).ok();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
