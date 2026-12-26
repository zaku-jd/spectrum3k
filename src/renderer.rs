use crate::config::{MeterTone, Palette, Settings, VisRgb};
use crate::spectrum::{DISPLAY_VALUES, SpectrumInbox};
use crate::taskbar::{self, Taskbar};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const VIS_CLASS: PCWSTR = w!("SPECTRUM3K_OVERLAY");
const LAYOUT_INTERVAL: Duration = Duration::from_millis(80);

pub struct SharedFalloff {
    pub falloff: Vec<i16>,
    pub peaks: Vec<i16>,
    pub taskbar_size: Option<(i32, i32)>,
}

struct DibSurface {
    dc: HDC,
    bitmap: HBITMAP,
    original: HGDIOBJ,
    #[cfg(test)]
    pixels: *mut u32,
    size: SIZE,
}

impl DibSurface {
    unsafe fn new(size: SIZE) -> Result<Self> {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return Err(Error::from_win32());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.cx,
                biHeight: -size.cy,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels: *mut c_void = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, None, 0) {
            Ok(bitmap) => bitmap,
            Err(error) => {
                DeleteDC(dc);
                return Err(error);
            }
        };
        let original = SelectObject(dc, bitmap);
        if original.is_invalid() {
            let error = Error::from_win32();
            DeleteObject(bitmap);
            DeleteDC(dc);
            return Err(error);
        }
        Ok(Self {
            dc,
            bitmap,
            original,
            #[cfg(test)]
            pixels: pixels.cast(),
            size,
        })
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.original);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

#[derive(Default)]
struct Paint {
    gradient: Option<(FillPalette, ID2D1LinearGradientBrush)>,
    peaks: Option<ID2D1SolidColorBrush>,
    meter: MeterPaint,
}

#[derive(PartialEq)]
struct FillPalette {
    kind: Palette,
    custom: [Option<VisRgb>; 5],
}

impl FillPalette {
    fn from_settings(settings: &Settings) -> Self {
        let legacy = [settings.color_bottom, settings.color_top];
        let custom = if settings.custom_colors.is_empty() {
            legacy.as_slice()
        } else {
            settings.custom_colors.as_slice()
        };
        Self {
            kind: settings.palette,
            custom: std::array::from_fn(|i| custom.get(i).copied()),
        }
    }

    fn stops(&self) -> Vec<D2D1_GRADIENT_STOP> {
        let green = VisRgb::new(0.14, 0.94, 0.21);
        let yellow = VisRgb::new(1.0, 0.87, 0.10);
        let red = VisRgb::new(1.0, 0.16, 0.13);
        let stop = |position, rgb| D2D1_GRADIENT_STOP {
            position,
            color: color(rgb),
        };
        match self.kind {
            Palette::Meter => vec![stop(0.0, green), stop(1.0, green)],
            Palette::Rainbow => vec![
                stop(0.0, red),
                stop(0.17, yellow),
                stop(0.34, green),
                stop(0.51, VisRgb::new(0.14, 0.9, 0.97)),
                stop(0.68, VisRgb::new(0.24, 0.34, 1.0)),
                stop(0.85, VisRgb::new(0.85, 0.23, 1.0)),
                stop(1.0, red),
            ],
            Palette::Custom | Palette::Mono => {
                let count = self.custom.iter().flatten().count();
                if count == 1 {
                    let only = self.custom[0].unwrap();
                    return vec![stop(0.0, only), stop(1.0, only)];
                }
                self.custom
                    .iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, &rgb)| stop(i as f32 / (count - 1) as f32, rgb))
                    .collect()
            }
        }
    }
}

fn color(rgb: VisRgb) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: rgb.r,
        g: rgb.g,
        b: rgb.b,
        a: 1.0,
    }
}

impl Paint {
    unsafe fn brushes(
        &mut self,
        target: &ID2D1RenderTarget,
        settings: &Settings,
        opacity: f32,
    ) -> Result<(
        &ID2D1LinearGradientBrush,
        &ID2D1SolidColorBrush,
        &mut MeterPaint,
    )> {
        let palette = FillPalette::from_settings(settings);
        if self
            .gradient
            .as_ref()
            .is_none_or(|(previous, _)| *previous != palette)
        {
            let stops = target.CreateGradientStopCollection(
                &palette.stops(),
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let brush = target.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: D2D_POINT_2F { x: 0.0, y: 0.0 },
                    endPoint: D2D_POINT_2F { x: 0.0, y: 1.0 },
                },
                None,
                &stops,
            )?;
            self.gradient = Some((palette, brush));
        }
        if self.peaks.is_none() {
            self.peaks = Some(target.CreateSolidColorBrush(&color(settings.color_peaks), None)?);
        }
        let gradient = &self.gradient.as_ref().unwrap().1;
        let peaks = self.peaks.as_ref().unwrap();
        gradient.SetOpacity(opacity);
        let peak_color = match settings.palette {
            Palette::Custom if settings.custom_peak_color => settings.color_peaks,
            _ => VisRgb::new(1.0, 1.0, 1.0),
        };
        peaks.SetColor(&color(peak_color));
        peaks.SetOpacity(opacity);
        Ok((gradient, peaks, &mut self.meter))
    }
}

fn meter_color([low, middle, high]: [VisRgb; 3], level: f32, gradient: bool) -> D2D1_COLOR_F {
    if !gradient {
        return color(if level >= 0.82 {
            high
        } else if level >= 0.55 {
            middle
        } else {
            low
        });
    }
    let (low, high, ratio) = if level < 0.55 {
        (low, middle, level / 0.55)
    } else {
        (middle, high, (level - 0.55) / 0.45)
    };
    let mix = |a, b| a + (b - a) * ratio;
    color(VisRgb::new(
        mix(low.r, high.r),
        mix(low.g, high.g),
        mix(low.b, high.b),
    ))
}

#[derive(Default)]
struct MeterPaint {
    solid: Option<ID2D1SolidColorBrush>,
    glow: Option<LedGlow>,
    strip: Option<(ID2D1Bitmap, ID2D1BitmapBrush)>,
    pixels: Vec<u32>,
}

const GLOW_TILE_WIDTH: usize = 32;
const GLOW_TILE_HEIGHT: usize = 24;
const GLOW_FACE_HALF_WIDTH: f32 = 10.0;
const GLOW_FACE_HALF_HEIGHT: f32 = 6.0;
const GLOW_BORDER: f32 = 6.0;
const GLOW_ATLAS_COLUMNS: usize = 16;
const GLOW_SHEET_HEIGHT: usize = GLOW_TILE_HEIGHT * (256 / GLOW_ATLAS_COLUMNS);

struct LedGlow {
    bitmap: ID2D1Bitmap,
    palette: (MeterTone, bool),
}

impl LedGlow {
    unsafe fn new(target: &ID2D1RenderTarget, palette: (MeterTone, bool)) -> Result<Self> {
        let width = GLOW_TILE_WIDTH * GLOW_ATLAS_COLUMNS;
        let height = GLOW_SHEET_HEIGHT * 2;
        let mut pixels = vec![0_u32; width * height];
        let stops = palette.0.stops();
        // The lower half of the atlas stores the soft light behind whole columns.
        let profile: [(bool, f32, f32); GLOW_TILE_WIDTH * GLOW_TILE_HEIGHT] =
            std::array::from_fn(|index| {
                let x = (index % GLOW_TILE_WIDTH) as f32 + 0.5 - GLOW_TILE_WIDTH as f32 * 0.5;
                let y = (index / GLOW_TILE_WIDTH) as f32 + 0.5 - GLOW_TILE_HEIGHT as f32 * 0.5;
                let dx = x.abs() - GLOW_FACE_HALF_WIDTH;
                let dy = y.abs() - GLOW_FACE_HALF_HEIGHT;
                let face = dx < 0.0 && dy < 0.0;
                let strength = if face {
                    (-0.5 * ((x / 3.3).powi(2) + (y / 3.0).powi(2))).exp()
                } else {
                    let distance = dx.max(0.0).hypot(dy.max(0.0)) / (GLOW_BORDER - 0.5);
                    let falloff = distance * distance;
                    (0.25 * (-18.0 * falloff).exp() + 0.12 * (-3.6 * falloff).exp())
                        * (1.0 - distance).max(0.0)
                };
                let fade = |normalized: f32| (1.0 - normalized * normalized).powi(2);
                let bloom = fade(x / (GLOW_TILE_WIDTH as f32 * 0.5))
                    * fade(y / (GLOW_TILE_HEIGHT as f32 * 0.5));
                (face, strength, bloom)
            });
        for value in 0..256 {
            let level = value as f32 / 255.0;
            let tint = meter_color(stops, level, palette.1);
            let energy = level.sqrt();
            let hottest = tint.r.max(tint.g).max(tint.b);
            let lamp = |channel: f32| channel / hottest * (0.90 + energy * 0.10);
            let [red, green, blue] = [lamp(tint.r), lamp(tint.g), lamp(tint.b)];
            let [bloom_red, bloom_green, bloom_blue] =
                [red, green, blue].map(|channel| channel.powf(1.55));
            let hotspot = 0.34 + 0.48 * energy;
            let halo = 0.55 + energy * 0.45;
            let bloom = 0.32 + energy * 0.30;
            let start = (value / GLOW_ATLAS_COLUMNS) * GLOW_TILE_HEIGHT * width
                + (value % GLOW_ATLAS_COLUMNS) * GLOW_TILE_WIDTH;
            for (index, (face, strength, bloom_shape)) in profile.iter().copied().enumerate() {
                let byte = |channel: f32| (channel * 255.0).round() as u8;
                let pixel = if face {
                    let whiten = hotspot * strength;
                    let mix = |channel| byte(channel + (1.0 - channel) * whiten);
                    [mix(blue), mix(green), mix(red), 255]
                } else {
                    let alpha = halo * strength;
                    [
                        byte(blue * alpha),
                        byte(green * alpha),
                        byte(red * alpha),
                        byte(alpha),
                    ]
                };
                let offset = index / GLOW_TILE_WIDTH * width + index % GLOW_TILE_WIDTH;
                pixels[start + offset] = u32::from_le_bytes(pixel);
                let alpha = bloom * bloom_shape;
                pixels[start + offset + GLOW_SHEET_HEIGHT * width] = u32::from_le_bytes([
                    byte(bloom_blue * alpha),
                    byte(bloom_green * alpha),
                    byte(bloom_red * alpha),
                    byte(alpha),
                ]);
            }
        }
        let bitmap = target.CreateBitmap(
            D2D_SIZE_U {
                width: width as u32,
                height: height as u32,
            },
            Some(pixels.as_ptr().cast()),
            width as u32 * 4,
            &D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            },
        )?;
        Ok(Self { bitmap, palette })
    }

    fn tile_origin(value: i16) -> (f32, f32) {
        let value = value.clamp(0, 255) as usize;
        (
            ((value % GLOW_ATLAS_COLUMNS) * GLOW_TILE_WIDTH) as f32,
            ((value / GLOW_ATLAS_COLUMNS) * GLOW_TILE_HEIGHT) as f32,
        )
    }

    fn bloom_padding(height: f32) -> f32 {
        (4.0 + height * 0.25).min(11.0)
    }

    unsafe fn draw_bloom(
        &self,
        target: &ID2D1RenderTarget,
        column: D2D_RECT_F,
        value: i16,
        opacity: f32,
    ) {
        let pad_y = Self::bloom_padding(column.bottom - column.top);
        let pad_x = (3.0 + (column.right - column.left) * 0.42).min(pad_y);
        let (x, y) = Self::tile_origin(value);
        let top = y + GLOW_SHEET_HEIGHT as f32;
        let source = D2D_RECT_F {
            left: x,
            top,
            right: x + GLOW_TILE_WIDTH as f32,
            bottom: top + GLOW_TILE_HEIGHT as f32,
        };
        let destination = D2D_RECT_F {
            left: column.left - pad_x,
            top: column.top - pad_y,
            right: column.right + pad_x,
            bottom: column.bottom + pad_y * 0.35,
        };
        target.DrawBitmap(
            &self.bitmap,
            Some(&destination),
            opacity,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            Some(&source),
        );
    }

    unsafe fn draw(&self, target: &ID2D1RenderTarget, cell: D2D_RECT_F, value: i16, opacity: f32) {
        let width = cell.right - cell.left;
        let height = cell.bottom - cell.top;
        // Crop the cached halo to the scale of the lamp. The face stays at the requested size.
        let extent = (width.min(height) * 0.75).min(3.0);
        let pad_x = (width * (GLOW_BORDER / (2.0 * GLOW_FACE_HALF_WIDTH))).min(extent);
        let pad_y = (height * (GLOW_BORDER / (2.0 * GLOW_FACE_HALF_HEIGHT))).min(extent);
        let source_half_width = GLOW_FACE_HALF_WIDTH * (1.0 + 2.0 * pad_x / width);
        let source_half_height = GLOW_FACE_HALF_HEIGHT * (1.0 + 2.0 * pad_y / height);
        let (x, y) = Self::tile_origin(value);
        let source_x = x + GLOW_TILE_WIDTH as f32 * 0.5;
        let source_y = y + GLOW_TILE_HEIGHT as f32 * 0.5;
        let source = D2D_RECT_F {
            left: source_x - source_half_width,
            top: source_y - source_half_height,
            right: source_x + source_half_width,
            bottom: source_y + source_half_height,
        };
        let destination = D2D_RECT_F {
            left: cell.left - pad_x,
            top: cell.top - pad_y,
            right: cell.right + pad_x,
            bottom: cell.bottom + pad_y,
        };
        target.DrawBitmap(
            &self.bitmap,
            Some(&destination),
            opacity,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            Some(&source),
        );
    }
}

impl MeterPaint {
    unsafe fn column_brushes(
        &mut self,
        target: &ID2D1RenderTarget,
        settings: &Settings,
        opacity: f32,
    ) -> Result<(&ID2D1SolidColorBrush, Option<&LedGlow>)> {
        if self.solid.is_none() {
            self.solid = Some(target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?);
        }
        let solid = self.solid.as_ref().unwrap();
        solid.SetOpacity(opacity);
        let glow = if settings.led_glow_enabled() {
            let palette = (settings.meter_tone, settings.meter_gradient);
            if self
                .glow
                .as_ref()
                .is_none_or(|glow| glow.palette != palette)
            {
                self.glow = Some(LedGlow::new(target, palette)?);
            }
            self.glow.as_ref()
        } else {
            None
        };
        Ok((solid, glow))
    }

    unsafe fn contour(
        &mut self,
        target: &ID2D1RenderTarget,
        width: u32,
        values: &StereoBins<'_>,
        tone: MeterTone,
        gradient: bool,
    ) -> Result<&ID2D1BitmapBrush> {
        if self.strip.is_none() || self.pixels.len() != width as usize {
            let bitmap = target.CreateBitmap(
                D2D_SIZE_U { width, height: 1 },
                None,
                0,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                },
            )?;
            let brush = target.CreateBitmapBrush(
                &bitmap,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                }),
                None,
            )?;
            self.strip = Some((bitmap, brush));
            self.pixels.resize(width as usize, 0);
        }
        // Match the horizontal cubic used by the outline. The one-row bitmap repeats vertically.
        static TABLES: OnceLock<[[[u32; 256]; 2]; MeterTone::ALL.len()]> = OnceLock::new();
        let tables = TABLES.get_or_init(|| {
            MeterTone::ALL.map(|tone| {
                let stops = tone.stops();
                [false, true].map(|gradient| {
                    std::array::from_fn(|level| {
                        let rgb = meter_color(stops, level as f32 / 255.0, gradient);
                        let byte = |channel: f32| (channel * 255.0).round() as u8;
                        u32::from_le_bytes([byte(rgb.b), byte(rgb.g), byte(rgb.r), 255])
                    })
                })
            })
        });
        let table = &tables[tone as usize][usize::from(gradient)];
        let last = values.len() - 1;
        for (x, pixel) in self.pixels.iter_mut().enumerate() {
            let position = (x as f32 + 0.5) * last as f32 / width as f32;
            let index = (position as usize).min(last - 1);
            let t = position - index as f32;
            let eased = t * t * (3.0 - 2.0 * t);
            let from = values.at(index) as f32;
            let to = values.at(index + 1) as f32;
            *pixel = table[(from + (to - from) * eased).round() as usize];
        }
        let (bitmap, brush) = self.strip.as_ref().unwrap();
        bitmap.CopyFromMemory(None, self.pixels.as_ptr().cast(), width * 4)?;
        Ok(brush)
    }
}

#[derive(Clone, Copy, Default)]
struct HeldPeak {
    height: i16,
    seconds_below: f32,
}

impl HeldPeak {
    fn update(&mut self, bar: i16, previous_peak: i16, elapsed: f32) -> i16 {
        const HOLD_SECONDS: f32 = 0.35;
        const FALL_ACCELERATION: f32 = 2.4 * 255.0;

        self.seconds_below += elapsed;
        let falling = (self.seconds_below - HOLD_SECONDS).max(0.0);
        let height = self.height as f32 - 0.5 * FALL_ACCELERATION * falling * falling;
        if bar >= previous_peak || bar as f32 >= height {
            *self = Self {
                height: bar,
                seconds_below: 0.0,
            };
            bar
        } else {
            height.round() as i16
        }
    }
}

pub struct Renderer {
    hwnd: HWND,
    shown: bool,
    presented: Option<RECT>,
    factory: Option<ID2D1Factory>,
    dc_target: Option<ID2D1DCRenderTarget>,
    surface: Option<DibSurface>,
    paint: Paint,
    falloff: Vec<i16>,
    peaks: Vec<i16>,
    held_peaks: Vec<HeldPeak>,
    bar_mode: bool,
}

impl Renderer {
    pub fn new(data_size: usize) -> Self {
        Self {
            hwnd: HWND::default(),
            shown: false,
            presented: None,
            factory: None,
            dc_target: None,
            surface: None,
            paint: Paint::default(),
            falloff: vec![0; data_size],
            peaks: vec![0; data_size],
            held_peaks: vec![HeldPeak::default(); data_size],
            bar_mode: false,
        }
    }

    fn init_window(&mut self) -> Result<()> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                lpszClassName: VIS_CLASS,
                ..Default::default()
            };
            if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_win32());
            }
            self.hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST,
                VIS_CLASS,
                w!("Spectrum3K Overlay"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                instance,
                None,
            )?;
            Ok(())
        }
    }

    fn update_position(&self, taskbar: HWND) -> Result<()> {
        unsafe {
            // Stay immediately above the taskbar and below shell flyouts and tooltips
            // already above it. Only change Z-order when another window breaks adjacency.
            let previous = GetWindow(taskbar, GW_HWNDPREV).unwrap_or_default();
            if previous == self.hwnd {
                return Ok(());
            }
            let topmost = |hwnd| GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            let after = if topmost(taskbar) {
                if previous.is_invalid() {
                    HWND_TOPMOST
                } else {
                    previous
                }
            } else if previous.is_invalid() || topmost(previous) {
                HWND_NOTOPMOST
            } else {
                previous
            };
            SetWindowPos(
                self.hwnd,
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        }
    }

    fn hide(&mut self) {
        if self.shown {
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.shown = false;
        }
    }

    fn factory(&mut self) -> Result<&ID2D1Factory> {
        if self.factory.is_none() {
            self.factory =
                Some(unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? });
        }
        Ok(self.factory.as_ref().unwrap())
    }

    fn target_properties(alpha_mode: D2D1_ALPHA_MODE) -> D2D1_RENDER_TARGET_PROPERTIES {
        D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: alpha_mode,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        }
    }

    fn render_d2d(&mut self, screen: RECT, band_height: i32, settings: &Settings) -> Result<()> {
        let size = SIZE {
            cx: screen.right - screen.left,
            cy: screen.bottom - screen.top,
        };
        unsafe {
            if self
                .surface
                .as_ref()
                .is_none_or(|surface| surface.size != size)
            {
                self.dc_target = None;
                self.paint = Paint::default();
                self.surface = Some(DibSurface::new(size)?);
            }
            if self.dc_target.is_none() {
                let target = self
                    .factory()?
                    .CreateDCRenderTarget(&Self::target_properties(
                        D2D1_ALPHA_MODE_PREMULTIPLIED,
                    ))?;
                let inner = RECT {
                    left: 0,
                    top: 0,
                    right: size.cx,
                    bottom: size.cy,
                };
                target.BindDC(self.surface.as_ref().unwrap().dc, &inner)?;
                self.dc_target = Some(target);
            }

            let target = self.dc_target.as_ref().unwrap();
            let opacity = settings.spectrum_opacity();
            let (gradient, peaks, meter) = self.paint.brushes(target, settings, 1.0)?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            let drawn = draw_spectrum(
                target,
                self.factory.as_ref().unwrap(),
                gradient,
                peaks,
                meter,
                &self.falloff,
                &self.peaks,
                size.cx as f32,
                size.cy as f32,
                band_height as f32,
                settings,
            );
            if let Err(error) = target.EndDraw(None, None) {
                self.dc_target = None;
                self.paint = Paint::default();
                return Err(error);
            }
            drawn?;

            let surface = self.surface.as_mut().unwrap();
            let destination = POINT {
                x: screen.left,
                y: screen.top,
            };
            let source = POINT::default();
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity * 255.0).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                self.hwnd,
                None,
                (self.presented != Some(screen)).then_some(&destination),
                Some(&size),
                surface.dc,
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            self.presented = Some(screen);
        }
        Ok(())
    }

    fn update_falloff(
        &mut self,
        new_values: Option<&[u8]>,
        settings: &Settings,
        elapsed: Duration,
    ) -> bool {
        if self.bar_mode != settings.columns() {
            self.bar_mode = settings.columns();
            self.held_peaks.fill(HeldPeak::default());
            self.peaks.fill(0);
        }
        let elapsed = elapsed.as_secs_f32();
        let decay = |rate: f32| (rate * elapsed).round().clamp(1.0, 255.0) as i16;
        let (bar_decay, peak_decay) = (decay(1300.0), decay(650.0));
        let mut active = false;
        for (i, (falloff, peak)) in self.falloff.iter_mut().zip(&mut self.peaks).enumerate() {
            let target = new_values
                .and_then(|values| values.get(i))
                .copied()
                .unwrap_or(0) as i16;
            *falloff = target.max(*falloff - bar_decay);
            *peak = if self.bar_mode {
                self.held_peaks[i].update(*falloff, *peak, elapsed)
            } else {
                target.max(*peak - peak_decay)
            };
            active |= (settings.show_peaks && *peak != 0) || *falloff != 0;
        }
        active
    }

    fn process_messages(&self) -> bool {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        true
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.paint = Paint::default();
        self.dc_target = None;
        if !self.hwnd.is_invalid() {
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

fn band_height(height: i32, settings: &Settings) -> i32 {
    (height * settings.max_height_percent() as i32 / 100).max(1)
}

struct StereoBins<'a> {
    values: &'a [i16],
    inverted: bool,
}

impl StereoBins<'_> {
    fn len(&self) -> usize {
        self.values.len() + 1
    }

    fn at(&self, index: usize) -> i16 {
        let half = self.values.len() / 2;
        if index == half {
            let edge = if self.inverted { half - 1 } else { 0 };
            return (self.values[edge] + self.values[half + edge]) / 2;
        }
        let (channel, outward) = if index < half {
            (0, half - 1 - index)
        } else {
            (half, index - half - 1)
        };
        let bin = if self.inverted {
            half - 1 - outward
        } else {
            outward
        };
        self.values[channel + bin]
    }
}

unsafe fn draw_spectrum(
    target: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    gradient: &ID2D1LinearGradientBrush,
    peak_brush: &ID2D1SolidColorBrush,
    meter: &mut MeterPaint,
    falloff: &[i16],
    peaks: &[i16],
    width: f32,
    bottom: f32,
    height: f32,
    settings: &Settings,
) -> Result<()> {
    if falloff.len() < 2 {
        return Ok(());
    }

    let values = StereoBins {
        values: falloff,
        inverted: settings.invert_direction,
    };
    let peak_values = StereoBins {
        values: peaks,
        inverted: settings.invert_direction,
    };
    let last = values.len() - 1;
    let x = |index: usize| width * (index as f32 / last as f32);
    let y = |value: i16| bottom - value as f32 * height / 255.0;
    let vertical = |top: f32| {
        gradient.SetStartPoint(D2D_POINT_2F { x: 0.0, y: bottom });
        gradient.SetEndPoint(D2D_POINT_2F {
            x: 0.0,
            y: top.min(bottom - 0.01),
        });
    };
    if settings.palette == Palette::Rainbow {
        gradient.SetStartPoint(D2D_POINT_2F { x: 0.0, y: bottom });
        gradient.SetEndPoint(D2D_POINT_2F {
            x: width,
            y: bottom,
        });
    } else {
        vertical(bottom - height);
    }
    if settings.columns() {
        let cap_thickness = if settings.show_peaks {
            settings.peak_thickness().min(height * 0.4)
        } else {
            0.0
        };
        let cap_gap = if settings.show_peaks {
            (height * 0.08).clamp(0.15, 1.5).min(height * 0.2)
        } else {
            0.0
        };
        let reach = height - cap_thickness - cap_gap;
        let bar_y = |value: i16| bottom - value as f32 * reach / 255.0;
        let opacity = gradient.GetOpacity() * if settings.led { 1.0 } else { 0.72 };
        gradient.SetOpacity(opacity);
        let (meter_brush, glow) = if settings.palette == Palette::Meter {
            let (brush, glow) = meter.column_brushes(target, settings, opacity)?;
            (Some(brush), glow)
        } else {
            (None, None)
        };
        let meter_stops = settings.meter_tone.stops();
        let (desired, spacing) = settings.column_width_and_spacing();
        let count = (((width + spacing) / (desired.max(1.0) + spacing)).floor() as usize)
            .clamp(1, values.len());
        let step = width / count as f32;
        let fixed_width = desired.min(width);
        let margin =
            ((width - count as f32 * fixed_width - (count - 1) as f32 * spacing) * 0.5).max(0.0);
        let inset = (spacing * 0.5).min((step - 1.0).max(0.0) * 0.5);
        let range = |i| i * values.len() / count..(i + 1) * values.len() / count;
        let column = |i| {
            if desired == 0.0 {
                (
                    i as f32 * step + if i == 0 { 0.0 } else { inset },
                    (i + 1) as f32 * step - if i + 1 == count { 0.0 } else { inset },
                )
            } else {
                let start = margin + i as f32 * (fixed_width + spacing);
                (start, start + fixed_width)
            }
        };
        let cell = (settings.led_height as f32).min(reach);
        if let Some(glow) = glow {
            for i in 0..count {
                let value = range(i).map(|j| values.at(j)).max().unwrap_or(0);
                let height = bottom - bar_y(value);
                if height >= cell * 0.5 {
                    let (left, right) = column(i);
                    glow.draw_bloom(
                        target,
                        D2D_RECT_F {
                            left,
                            right,
                            top: bottom - height.max(cell),
                            bottom,
                        },
                        value,
                        opacity,
                    );
                }
            }
        }
        for i in 0..count {
            let bins = range(i);
            let value = bins.clone().map(|j| values.at(j)).max().unwrap_or(0);
            let peak = if settings.show_peaks {
                bins.map(|j| peak_values.at(j)).max().unwrap_or(0)
            } else {
                0
            };
            if value == 0 && peak == 0 {
                continue;
            }
            let (left, right) = column(i);
            if value > 0 {
                let top = bar_y(value);
                let fill: &ID2D1Brush = if let Some(brush) = meter_brush {
                    if glow.is_none() {
                        brush.SetColor(&meter_color(
                            meter_stops,
                            value as f32 / 255.0,
                            settings.meter_gradient,
                        ));
                    }
                    brush
                } else {
                    if settings.palette == Palette::Custom {
                        vertical(top);
                    }
                    gradient
                };
                if settings.led {
                    let cell = settings.led_height as f32;
                    let mut offset = 0.0;
                    while offset < reach {
                        let lit_height = cell.min(reach - offset);
                        if bottom - top < offset + lit_height * 0.5 {
                            break;
                        }
                        let rect = D2D_RECT_F {
                            left,
                            right,
                            top: bottom - offset - lit_height,
                            bottom: bottom - offset,
                        };
                        if let Some(glow) = glow {
                            glow.draw(target, rect, value, opacity);
                        } else {
                            target.FillRectangle(&rect, fill);
                        }
                        offset += cell + 1.0;
                    }
                } else {
                    target.FillRectangle(
                        &D2D_RECT_F {
                            left,
                            top,
                            right,
                            bottom,
                        },
                        fill,
                    );
                }
            }
            if peak > 0 {
                let cap_bottom = bar_y(peak) - cap_gap;
                let cap = D2D_RECT_F {
                    left,
                    top: cap_bottom - cap_thickness,
                    right,
                    bottom: cap_bottom,
                };
                if let Some(glow) = glow {
                    glow.draw(target, cap, peak, opacity);
                } else {
                    if settings.led && meter_brush.is_some() {
                        peak_brush.SetColor(&meter_color(
                            meter_stops,
                            peak as f32 / 255.0,
                            settings.meter_gradient,
                        ));
                    }
                    target.FillRectangle(&cap, peak_brush);
                }
            }
        }
        return Ok(());
    }

    if let Some(max) = falloff.iter().copied().max().filter(|&value| value > 0)
        && let Ok(path) = factory.CreatePathGeometry()
        && let Ok(sink) = path.Open()
    {
        // Fill one silhouette across the shared center to avoid antialiasing seams.
        let mut previous = D2D_POINT_2F {
            x: 0.0,
            y: y(values.at(0)),
        };
        sink.BeginFigure(previous, D2D1_FIGURE_BEGIN_FILLED);
        for i in 1..=last {
            let next = D2D_POINT_2F {
                x: x(i),
                y: y(values.at(i)),
            };
            add_segment(&sink, previous, next);
            previous = next;
        }
        sink.AddLine(D2D_POINT_2F {
            x: width,
            y: bottom,
        });
        sink.AddLine(D2D_POINT_2F { x: 0.0, y: bottom });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            let fill: &ID2D1Brush = if settings.palette == Palette::Meter {
                let strip = meter.contour(
                    target,
                    width as u32,
                    &values,
                    settings.meter_tone,
                    settings.meter_gradient,
                )?;
                strip.SetOpacity(gradient.GetOpacity());
                strip
            } else {
                if settings.palette == Palette::Custom {
                    vertical(y(max));
                }
                gradient
            };
            target.FillGeometry(&path, fill, None);
        }
    }

    if settings.show_peaks
        && peaks.iter().any(|&value| value > 0)
        && let Ok(path) = factory.CreatePathGeometry()
        && let Ok(sink) = path.Open()
    {
        let point = |index: usize| D2D_POINT_2F {
            x: x(index),
            y: y(peak_values.at(index)),
        };
        let mut open = false;
        let mut previous = point(0);
        for i in 1..=last {
            let next = point(i);
            if previous.y < bottom || next.y < bottom {
                if !open {
                    sink.BeginFigure(previous, D2D1_FIGURE_BEGIN_HOLLOW);
                    open = true;
                }
                add_segment(&sink, previous, next);
            } else if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                open = false;
            }
            previous = next;
        }
        if open {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        if sink.Close().is_ok() {
            target.DrawGeometry(&path, peak_brush, settings.peak_thickness(), None);
        }
    }
    Ok(())
}

unsafe fn add_segment(sink: &ID2D1GeometrySink, from: D2D_POINT_2F, to: D2D_POINT_2F) {
    if from.y != to.y {
        let third = (to.x - from.x) / 3.0;
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: from.x + third,
                y: from.y,
            },
            point2: D2D_POINT_2F {
                x: to.x - third,
                y: to.y,
            },
            point3: to,
        });
    } else {
        sink.AddLine(to);
    }
}

pub fn render_loop(
    inbox: Arc<Mutex<SpectrumInbox>>,
    settings: Arc<Mutex<Settings>>,
    stop: Arc<AtomicBool>,
    shared_falloff: Arc<Mutex<SharedFalloff>>,
) {
    taskbar::use_physical_coordinates();
    let mut renderer = Renderer::new(DISPLAY_VALUES);
    if let Err(error) = renderer.init_window() {
        log::error!("Failed to create taskbar overlay: {error}");
        return;
    }
    let mut current = None;
    let mut next_layout = Instant::now();
    let mut next_frame = next_layout;
    let mut last_frame = next_layout;
    let mut frame_interval = Duration::ZERO;
    let mut active = false;
    let mut logged_render_error = false;

    while !stop.load(Ordering::Relaxed) && renderer.process_messages() {
        let now = Instant::now();
        let settings = settings.lock().unwrap().clone();
        let interval = Duration::from_millis(settings.sleep_time_ms.max(1) as u64);
        if interval != frame_interval {
            frame_interval = interval;
            next_frame = now;
        }
        let draw_frame = now >= next_frame;
        if draw_frame {
            next_frame = now + frame_interval;
            // Keep the preview and falloff active even while Explorer or the overlay is hidden.
            let frame = inbox.lock().unwrap().take();
            active = renderer.update_falloff(
                frame.as_ref().map(|frame| frame.as_slice()),
                &settings,
                now.saturating_duration_since(last_frame),
            );
            last_frame = now;
            if let Ok(mut shared) = shared_falloff.lock() {
                shared.falloff.copy_from_slice(&renderer.falloff);
                shared.peaks.copy_from_slice(&renderer.peaks);
            }
        }

        if now >= next_layout {
            next_layout = now + LAYOUT_INTERVAL;
            let taskbar = Taskbar::locate();
            if current != taskbar {
                current = taskbar;
                renderer.hide();
                if let Some(taskbar) = current {
                    let rect = taskbar.rect;
                    shared_falloff.lock().unwrap().taskbar_size =
                        Some((rect.right - rect.left, rect.bottom - rect.top));
                }
            }
            if renderer.shown
                && let Some(taskbar) = current
                && renderer.update_position(taskbar.hwnd()).is_err()
            {
                renderer.hide();
            }
        }

        let visible = current.filter(|_| active && settings.spectrum_opacity() > 0.0);
        if let Some(taskbar) = visible {
            if draw_frame || !renderer.shown {
                let mut band = taskbar.rect;
                let height = band_height(band.bottom - band.top, &settings);
                let padding = if settings.led_glow_enabled() {
                    LedGlow::bloom_padding(height as f32).ceil() as i32
                } else {
                    0
                };
                band.top = band.top.max(band.bottom - height - padding);
                match renderer.render_d2d(band, height, &settings) {
                    Ok(()) => {
                        logged_render_error = false;
                        if !renderer.shown && renderer.update_position(taskbar.hwnd()).is_ok() {
                            renderer.shown = unsafe {
                                SetWindowPos(
                                    renderer.hwnd,
                                    None,
                                    0,
                                    0,
                                    0,
                                    0,
                                    SWP_NOMOVE
                                        | SWP_NOSIZE
                                        | SWP_NOACTIVATE
                                        | SWP_NOZORDER
                                        | SWP_SHOWWINDOW,
                                )
                                .is_ok()
                            };
                        }
                    }
                    Err(error) => {
                        if !logged_render_error {
                            log::warn!("Failed to render taskbar overlay: {error}");
                            logged_render_error = true;
                        }
                        renderer.hide();
                    }
                }
            }
        } else {
            renderer.hide();
        }

        std::thread::sleep(
            next_frame
                .min(next_layout)
                .saturating_duration_since(Instant::now()),
        );
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_meter_tones_step_in_retro_and_interpolate_in_gradient() {
        for tone in [
            MeterTone::Green,
            MeterTone::Teal,
            MeterTone::Amber,
            MeterTone::IceBlue,
        ] {
            let [low, middle, high] = tone.stops();
            let rgb = |value: D2D1_COLOR_F| VisRgb::new(value.r, value.g, value.b);
            assert_eq!(rgb(meter_color(tone.stops(), 0.3, false)), low);
            assert_eq!(rgb(meter_color(tone.stops(), 0.6, false)), middle);
            assert_eq!(rgb(meter_color(tone.stops(), 0.9, false)), high);
            let blend = rgb(meter_color(tone.stops(), 0.275, true));
            let expected = VisRgb::new(
                (low.r + middle.r) * 0.5,
                (low.g + middle.g) * 0.5,
                (low.b + middle.b) * 0.5,
            );
            assert!((blend.r - expected.r).abs() < 0.0001);
            assert!((blend.g - expected.g).abs() < 0.0001);
            assert!((blend.b - expected.b).abs() < 0.0001);
        }
    }

    #[test]
    fn stereo_join_keeps_each_channels_bins_in_both_directions() {
        let values = [20, 40, 60, 100, 120, 140];
        let displayed = |inverted| {
            let bins = StereoBins {
                values: &values,
                inverted,
            };
            (0..bins.len()).map(|i| bins.at(i)).collect::<Vec<_>>()
        };
        assert_eq!(displayed(false), [60, 40, 20, 60, 100, 120, 140]);
        assert_eq!(displayed(true), [20, 40, 60, 100, 140, 120, 100]);
    }

    #[test]
    fn new_frame_sets_height_and_falls_off_quickly() {
        let mut renderer = Renderer::new(2);
        let elapsed = Duration::from_millis(15);
        let settings = Settings::default();
        renderer.update_falloff(Some(&[64, 255]), &settings, elapsed);
        assert_eq!(renderer.falloff[0], 64);
        assert_eq!(renderer.falloff[1], 255);
        renderer.update_falloff(None, &settings, elapsed);
        assert_eq!(renderer.falloff[1], 235);
        assert_eq!(renderer.peaks[1], 245);
    }

    #[test]
    fn caps_hold_for_each_bar_then_accelerate_and_reset_on_a_new_peak() {
        let mut renderer = Renderer::new(2);
        let settings = Settings {
            bars: true,
            ..Settings::default()
        };
        renderer.update_falloff(Some(&[255, 0]), &settings, Duration::ZERO);
        renderer.update_falloff(Some(&[0, 204]), &settings, Duration::from_millis(300));
        assert_eq!(renderer.falloff[0], 0);
        assert_eq!(renderer.peaks, [255, 204]);

        renderer.update_falloff(None, &settings, Duration::from_millis(200));
        let first = renderer.peaks[0];
        assert!(first < 255);
        assert_eq!(renderer.peaks[1], 204);
        renderer.update_falloff(None, &settings, Duration::from_millis(200));
        assert!(first - renderer.peaks[0] > 255 - first);

        renderer.update_falloff(Some(&[255, 0]), &settings, Duration::from_millis(10));
        renderer.update_falloff(None, &settings, Duration::from_millis(300));
        assert_eq!(renderer.peaks[0], 255);
        assert!(!renderer.update_falloff(None, &settings, Duration::from_secs(2)));
    }

    #[test]
    fn d2d_spectrum_fills_both_edges_and_the_center() -> Result<()> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&Renderer::target_properties(
                D2D1_ALPHA_MODE_PREMULTIPLIED,
            ))?;
            let mut paint = Paint::default();
            let values = [130; 256];
            let peaks = [160; 256];
            for width in [1920, 2559, 2560, 3840] {
                let height = 32;
                let surface = DibSurface::new(SIZE {
                    cx: width,
                    cy: height,
                })?;
                target.BindDC(
                    surface.dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height,
                    },
                )?;
                for bars in [false, true] {
                    for invert_direction in [false, true] {
                        let settings = Settings {
                            bars,
                            invert_direction,
                            peak_thickness: 2.0,
                            ..Settings::default()
                        };
                        let (gradient, peak_brush, meter) =
                            paint.brushes(&target, &settings, 1.0)?;
                        target.BeginDraw();
                        target.Clear(Some(&D2D1_COLOR_F::default()));
                        draw_spectrum(
                            &target,
                            &factory,
                            gradient,
                            peak_brush,
                            meter,
                            &values,
                            &peaks,
                            width as f32,
                            height as f32,
                            height as f32,
                            &settings,
                        )?;
                        target.EndDraw(None, None)?;
                        GdiFlush();
                        let pixels =
                            std::slice::from_raw_parts(surface.pixels, (height * width) as usize);
                        let row = &pixels[((height - 1) * width) as usize..];
                        if bars {
                            for x in [0, width / 2, width - 1] {
                                assert!(row[x as usize] >> 24 >= 180);
                                assert_eq!(pixels[(11 * width + x) as usize] >> 24, 255);
                                assert_eq!(pixels[(14 * width + x) as usize] >> 24, 0);
                            }
                            assert!(row.iter().any(|pixel| pixel >> 24 < 128));
                        } else {
                            assert!(
                                row.iter().all(|pixel| pixel >> 24 == 255),
                                "{width}px, inverted={invert_direction}"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn both_meter_palettes_color_each_column_from_its_reached_level() -> Result<()> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&Renderer::target_properties(
                D2D1_ALPHA_MODE_PREMULTIPLIED,
            ))?;
            let (width, height) = (80, 40);
            let surface = DibSurface::new(SIZE {
                cx: width,
                cy: height,
            })?;
            target.BindDC(
                surface.dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            let mut paint = Paint::default();
            for ((bars, led), meter_gradient) in [(true, false), (false, true), (false, false)]
                .into_iter()
                .flat_map(|style| [false, true].map(|gradient| (style, gradient)))
            {
                let settings = Settings {
                    bars,
                    led,
                    led_glow: false,
                    show_peaks: false,
                    palette: Palette::Meter,
                    meter_gradient,
                    bar_spacing: 0,
                    led_spacing: 0,
                    ..Settings::default()
                };
                let (fill, peaks, meter) = paint.brushes(&target, &settings, 1.0)?;
                target.BeginDraw();
                target.Clear(Some(&D2D1_COLOR_F::default()));
                draw_spectrum(
                    &target,
                    &factory,
                    fill,
                    peaks,
                    meter,
                    &[255, 166, 38, 255, 166, 38],
                    &[255; 6],
                    width as f32,
                    height as f32,
                    height as f32,
                    &settings,
                )?;
                target.EndDraw(None, None)?;
                GdiFlush();
                let pixel = |x, y| *surface.pixels.add((y * width + x) as usize);
                let red = |pixel: u32| (pixel >> 16) & 255u32;
                let green = |pixel: u32| (pixel >> 8) & 255u32;
                let center = width / 2;
                let base = pixel(center, 38);
                assert!(
                    red(base) > 150 && green(base) < 70,
                    "red base, bars={bars}, led={led}, gradient={meter_gradient}"
                );
                assert_eq!(base, pixel(center, 2), "tip and base share the same color");
                assert!(
                    green(pixel(0, 38)) > red(pixel(0, 38)),
                    "quiet column is green"
                );
                if led {
                    assert_eq!(pixel(center, 36) >> 24, 0, "flat LEDs have clear gaps");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn led_glow_adds_a_soft_edge_and_a_bright_center_only_when_enabled() -> Result<()> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&Renderer::target_properties(
                D2D1_ALPHA_MODE_PREMULTIPLIED,
            ))?;
            let (width, height) = (80, 40);
            let surface = DibSurface::new(SIZE {
                cx: width,
                cy: height,
            })?;
            target.BindDC(
                surface.dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            let mut paint = Paint::default();
            for led_glow in [false, true] {
                let settings = Settings {
                    led: true,
                    led_glow,
                    show_peaks: false,
                    palette: Palette::Meter,
                    meter_tone: MeterTone::Teal,
                    led_width: 8,
                    led_spacing: 2,
                    ..Settings::default()
                };
                let (fill, peaks, meter) = paint.brushes(&target, &settings, 1.0)?;
                target.BeginDraw();
                target.Clear(Some(&D2D1_COLOR_F::default()));
                draw_spectrum(
                    &target,
                    &factory,
                    fill,
                    peaks,
                    meter,
                    &[219; 16],
                    &[0; 16],
                    width as f32,
                    height as f32,
                    26.0,
                    &settings,
                )?;
                target.EndDraw(None, None)?;
                GdiFlush();
                let pixel = |x, y| *surface.pixels.add((y * width + x) as usize);
                let red = |pixel: u32| (pixel >> 16) & 255;
                let center = pixel(35, 38);
                let gap_alpha = pixel(35, 36) >> 24;
                let bloom_alpha = pixel(35, 12) >> 24;
                assert_eq!(center >> 24, 255);
                assert_eq!(pixel(35, 0) >> 24, 0, "light stays local to the lit rows");
                if led_glow {
                    assert!(red(center) > red(pixel(31, 38)) + 30);
                    assert!(
                        (1..210).contains(&gap_alpha),
                        "glow alpha in gap: {gap_alpha}"
                    );
                    assert!(
                        bloom_alpha >= 10,
                        "halo is visible above the brightest LED row: {bloom_alpha}"
                    );
                } else {
                    assert_eq!(red(center), 8);
                    assert_eq!(gap_alpha, 0);
                    assert_eq!(bloom_alpha, 0);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn retro_led_peaks_keep_the_color_of_the_held_level() -> Result<()> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&Renderer::target_properties(
                D2D1_ALPHA_MODE_PREMULTIPLIED,
            ))?;
            let (width, height) = (80, 40);
            let surface = DibSurface::new(SIZE {
                cx: width,
                cy: height,
            })?;
            target.BindDC(
                surface.dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            let settings = Settings {
                led: true,
                led_glow: false,
                palette: Palette::Meter,
                peak_thickness: 2.0,
                led_spacing: 0,
                ..Settings::default()
            };
            let mut paint = Paint::default();
            let (fill, peaks, meter) = paint.brushes(&target, &settings, 1.0)?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            draw_spectrum(
                &target,
                &factory,
                fill,
                peaks,
                meter,
                &[80; 6],
                &[245, 173, 110, 245, 173, 110],
                width as f32,
                height as f32,
                height as f32,
                &settings,
            )?;
            target.EndDraw(None, None)?;
            GdiFlush();
            let pixel = |x, y| *surface.pixels.add((y * width + x) as usize) & 0x00ff_ffff;
            let near = |actual: u32, expected: u32| {
                [0, 8, 16]
                    .into_iter()
                    .all(|shift| ((actual >> shift) as u8).abs_diff((expected >> shift) as u8) <= 1)
            };
            assert!(
                near(pixel(40, 2), 0x00ff_2921),
                "red held peak above a green column"
            );
            assert!(near(pixel(62, 12), 0x00ff_de1a), "yellow held peak");
            assert!(near(pixel(75, 21), 0x0024_f036), "green held peak");
            assert_eq!(
                pixel(40, 38),
                pixel(75, 21),
                "column has fallen back to green"
            );
        }
        Ok(())
    }
}
