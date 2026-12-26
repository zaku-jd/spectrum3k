use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VisRgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl VisRgb {
    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }

    fn normalize(&mut self, fallback: Self) {
        self.r = safe_range(self.r, 0.0, 1.0, fallback.r);
        self.g = safe_range(self.g, 0.0, 1.0, fallback.g);
        self.b = safe_range(self.b, 0.0, 1.0, fallback.b);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumScale {
    #[default]
    Punch,
    Decibel,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Palette {
    #[default]
    Custom,
    Meter,
    Rainbow,
    #[serde(skip_serializing)]
    Mono,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeterTone {
    #[default]
    Classic,
    Green,
    Teal,
    Amber,
    IceBlue,
}

impl MeterTone {
    pub const ALL: [Self; 5] = [
        Self::Classic,
        Self::Green,
        Self::Teal,
        Self::Amber,
        Self::IceBlue,
    ];

    pub fn stops(self) -> [VisRgb; 3] {
        let rgb = |(red, green, blue)| {
            VisRgb::new(
                red as f32 / 255.0,
                green as f32 / 255.0,
                blue as f32 / 255.0,
            )
        };
        match self {
            Self::Classic => [
                VisRgb::new(0.14, 0.94, 0.21),
                VisRgb::new(1.0, 0.87, 0.10),
                VisRgb::new(1.0, 0.16, 0.13),
            ],
            // Yellow-green and amber indicator lamps, and two fluorescent-display tints.
            Self::Green => [(85, 166, 0), (129, 222, 0), (172, 255, 8)].map(rgb),
            Self::Teal => [(0, 158, 109), (0, 226, 166), (8, 255, 204)].map(rgb),
            Self::Amber => [(195, 66, 0), (253, 119, 1), (255, 169, 18)].map(rgb),
            Self::IceBlue => [(0, 111, 200), (0, 169, 253), (6, 207, 255)].map(rgb),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub color_top: VisRgb,
    pub color_bottom: VisRgb,
    pub color_peaks: VisRgb,
    pub sleep_time_ms: u32,
    pub bars: bool,
    pub invert_direction: bool,
    pub gain: f32,
    pub spectrum_scale: SpectrumScale,
    pub auto_level: bool,
    pub spectrum_opacity: f32,
    pub max_height_percent: u32,
    pub peak_thickness: f32,
    pub led: bool,
    pub palette: Palette,
    pub meter_gradient: bool,
    pub meter_tone: MeterTone,
    pub led_glow: bool,
    #[serde(rename = "mono_color", skip_serializing)]
    pub(crate) legacy_mono_color: Option<VisRgb>,
    pub custom_colors: Vec<VisRgb>,
    pub custom_peak_color: bool,
    pub show_peaks: bool,
    pub bar_width: u32,
    pub bar_spacing: u32,
    pub led_width: u32,
    pub led_spacing: u32,
    pub led_height: u32,
}

const DEFAULT_GAIN: f32 = 10.0;
const DEFAULT_OPACITY: f32 = 0.5;
const DEFAULT_PEAK_THICKNESS: f32 = 1.0;

impl Default for Settings {
    fn default() -> Self {
        Self {
            color_top: VisRgb::new(1.0, 1.0, 1.0),
            color_bottom: VisRgb::new(0.0, 0.0, 0.0),
            color_peaks: VisRgb::new(1.0, 1.0, 1.0),
            sleep_time_ms: 15,
            bars: false,
            invert_direction: false,
            gain: DEFAULT_GAIN,
            spectrum_scale: SpectrumScale::Punch,
            auto_level: false,
            spectrum_opacity: DEFAULT_OPACITY,
            max_height_percent: 50,
            peak_thickness: DEFAULT_PEAK_THICKNESS,
            led: false,
            palette: Palette::Custom,
            meter_gradient: false,
            meter_tone: MeterTone::Classic,
            led_glow: true,
            legacy_mono_color: None,
            custom_colors: Vec::new(),
            custom_peak_color: true,
            show_peaks: true,
            bar_width: 0,
            bar_spacing: 1,
            led_width: 0,
            led_spacing: 2,
            led_height: 3,
        }
    }
}

fn safe_range(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

impl Settings {
    pub fn gain(&self) -> f32 {
        safe_range(self.gain, 0.5, 10.0, DEFAULT_GAIN)
    }
    pub fn spectrum_opacity(&self) -> f32 {
        safe_range(self.spectrum_opacity, 0.0, 1.0, DEFAULT_OPACITY)
    }
    pub fn max_height_percent(&self) -> u32 {
        self.max_height_percent.clamp(1, 100)
    }
    pub fn peak_thickness(&self) -> f32 {
        safe_range(self.peak_thickness, 0.5, 5.0, DEFAULT_PEAK_THICKNESS)
    }

    pub fn columns(&self) -> bool {
        self.bars || self.led
    }

    pub fn led_glow_enabled(&self) -> bool {
        self.led && self.palette == Palette::Meter && self.led_glow
    }

    pub fn column_width_and_spacing(&self) -> (f32, f32) {
        if self.led {
            (
                self.led_width.min(32) as f32,
                self.led_spacing.min(16) as f32,
            )
        } else {
            (
                self.bar_width.min(32) as f32,
                self.bar_spacing.min(16) as f32,
            )
        }
    }

    pub fn normalize(&mut self) {
        self.gain = self.gain();
        self.spectrum_opacity = self.spectrum_opacity();
        self.max_height_percent = self.max_height_percent();
        self.peak_thickness = self.peak_thickness();
        self.sleep_time_ms = self.sleep_time_ms.clamp(1, 100);
        let fallback = Self::default();
        self.color_top.normalize(fallback.color_top);
        self.color_bottom.normalize(fallback.color_bottom);
        self.color_peaks.normalize(fallback.color_peaks);
        let legacy_mono = self.legacy_mono_color.take();
        if self.palette == Palette::Mono {
            let mut fill = legacy_mono.unwrap_or(VisRgb::new(1.0, 0.72, 0.17));
            fill.normalize(fallback.color_top);
            self.palette = Palette::Custom;
            self.custom_colors = vec![fill];
            self.color_bottom = fill;
            self.color_top = fill;
            self.color_peaks = VisRgb::new(
                fill.r * 0.65 + 0.35,
                fill.g * 0.65 + 0.35,
                fill.b * 0.65 + 0.35,
            );
            self.custom_peak_color = true;
        }
        self.custom_colors.truncate(5);
        for color in &mut self.custom_colors {
            color.normalize(fallback.color_top);
        }
        self.bar_width = self.bar_width.min(32);
        self.led_width = self.led_width.min(32);
        self.bar_spacing = self.bar_spacing.min(16);
        self.led_spacing = self.led_spacing.min(16);
        self.led_height = self.led_height.clamp(1, 12);
        self.bars &= !self.led;
    }

    fn config_path() -> std::io::Result<PathBuf> {
        Ok(std::env::current_exe()?.with_file_name("spectrum3k.toml"))
    }

    pub fn load() -> Self {
        let Ok(path) = Self::config_path() else {
            return Self::default();
        };
        let data = match std::fs::read_to_string(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::read_to_string(path.with_file_name("vis_taskbar.toml"))
            }
            other => other,
        };
        match data {
            Ok(data) => match toml::from_str::<Self>(&data) {
                Ok(mut settings) => {
                    settings.normalize();
                    settings
                }
                Err(error) => {
                    log::warn!("Failed to parse settings: {error}");
                    Self::default()
                }
            },
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                log::warn!("Failed to read settings: {error}");
                Self::default()
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<(), Box<dyn std::error::Error>> {
        let path = Self::config_path()?;
        let draft = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&draft, toml::to_string_pretty(self)?)?;
        if let Err(error) = std::fs::rename(&draft, &path) {
            let _ = std::fs::remove_file(draft);
            return Err(error.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_mono_keeps_its_fill_and_peaks_as_custom_colors() {
        let mut settings: Settings = toml::from_str(
            "palette = \"mono\"\ngain = 5.5\n[mono_color]\nr = 0.0\ng = 1.0\nb = 0.0",
        )
        .unwrap();
        settings.normalize();
        assert_eq!(settings.palette, Palette::Custom);
        assert_eq!(settings.custom_colors, [VisRgb::new(0.0, 1.0, 0.0)]);
        assert_eq!(settings.color_peaks, VisRgb::new(0.35, 1.0, 0.35));
        assert_eq!(settings.gain(), 5.5);
        assert!(!toml::to_string(&settings).unwrap().contains("mono"));
    }

    #[test]
    fn fresh_settings_use_the_monochrome_spectrum_preset() {
        let settings = Settings::default();
        let white = VisRgb::new(1.0, 1.0, 1.0);
        assert_eq!(settings.color_top, white);
        assert_eq!(settings.color_peaks, white);
        assert_eq!(settings.color_bottom, VisRgb::new(0.0, 0.0, 0.0));
        assert_eq!(settings.gain(), 10.0);
        assert_eq!(settings.peak_thickness(), 1.0);
        assert_eq!(settings.max_height_percent(), 50);
        assert_eq!(settings.spectrum_opacity(), 0.5);
        assert!(!settings.bars);
        assert!(!settings.invert_direction);
        assert_eq!(settings.spectrum_scale, SpectrumScale::Punch);
        assert!(!settings.auto_level);
    }

    #[test]
    fn settings_survive_toml_round_trip() {
        let settings = Settings {
            led: true,
            peak_thickness: 3.5,
            gain: 7.5,
            spectrum_scale: SpectrumScale::Decibel,
            auto_level: true,
            palette: Palette::Custom,
            custom_colors: vec![VisRgb::new(0.0, 0.8, 0.2), VisRgb::new(1.0, 0.5, 0.0)],
            meter_tone: MeterTone::Teal,
            custom_peak_color: false,
            led_width: 12,
            led_spacing: 4,
            led_height: 5,
            led_glow: false,
            show_peaks: false,
            ..Settings::default()
        };
        let restored: Settings =
            toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(settings, restored);
    }

    #[test]
    fn old_preferences_load_with_retired_options_ignored() {
        let settings: Settings = toml::from_str(
            r#"
            step_multiplier = 2
            freq_cutoff_hz = 18000
            motion = "Classic"
            mask_icons = true
            window_type = "BlackmanHarris"
            bin_merge = "Average"
            log_spread = true
            gain = 5.5
            bars = true
            [color_top]
            r = 0.2
            g = 0.4
            b = 0.6
        "#,
        )
        .unwrap();
        assert_eq!(settings.color_top, VisRgb::new(0.2, 0.4, 0.6));
        assert!(settings.bars);
        assert_eq!(settings.palette, Palette::Custom);
        assert!(settings.custom_colors.is_empty());
        assert!(settings.show_peaks);
        assert_eq!(settings.gain, 5.5);
        assert_eq!(settings.spectrum_scale, SpectrumScale::Punch);
        assert!(!settings.auto_level);
        let saved = toml::to_string(&settings).unwrap();
        for key in [
            "freq_cutoff_hz",
            "mask_icons",
            "motion",
            "window_type",
            "bin_merge",
            "log_spread",
        ] {
            assert!(!saved.contains(key));
        }
    }
}
